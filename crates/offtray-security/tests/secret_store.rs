//! Secret stores and key material (port of the legacy
//! `secret-store.test.ts`, plus `KeyMaterial`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;

use offtray_contracts::provider::SecretKey;
use offtray_security::SecretString;
use offtray_security::keys::{KeyMaterial, KeyMaterialError, KeyMaterialOrigin};
use offtray_security::secret::Key32;
use offtray_security::secret_store::{
    FileSecretStore, MemorySecretStore, SecretStore, SecretStoreError,
};
use offtray_security::tokens::{b64url, fill_random};
use support::{TempDir, mode, set_mode, write_file};

const CANARY: &str = "CANARY-secret-7f3a9c1e-synthetic-app-password";

fn k(name: &str) -> SecretKey {
    SecretKey::new(name).unwrap()
}

fn s(v: &str) -> SecretString {
    SecretString::from(v)
}

struct Dirs {
    root: TempDir,
}

impl Dirs {
    fn new() -> Self {
        let root = TempDir::new("store");
        std::fs::create_dir(root.join("keys")).unwrap();
        set_mode(&root.join("keys"), 0o700);
        let mut key = [0u8; 32];
        fill_random(&mut key).unwrap();
        write_file(&root.join("keys/wrap.key"), &key, 0o600);
        Self { root }
    }
    fn key(&self) -> std::path::PathBuf {
        self.root.join("keys/wrap.key")
    }
    fn store(&self) -> std::path::PathBuf {
        self.root.join("data/secrets.json")
    }
}

#[tokio::test]
async fn memory_store_round_trips() {
    let st = MemorySecretStore::new();
    st.set(&k("account/a1/imap"), &s("v")).await.unwrap();
    assert_eq!(
        st.get(&k("account/a1/imap"))
            .await
            .unwrap()
            .unwrap()
            .expose(),
        "v"
    );
    st.delete(&k("account/a1/imap")).await.unwrap();
    assert!(st.get(&k("account/a1/imap")).await.unwrap().is_none());
    st.delete(&k("account/a1/imap")).await.unwrap();
    assert!(
        SecretKey::new("../escape").is_err(),
        "key names are validated by the type"
    );
    assert!(SecretKey::new("UPPER").is_err());
    let big = "x".repeat(65_537);
    assert!(matches!(
        st.set(&k("big"), &s(&big)).await,
        Err(SecretStoreError::ValueTooLarge)
    ));
    assert!(!format!("{st:?}").contains("v\""));
}

#[tokio::test]
async fn file_store_seals_values_never_writes_plaintext_and_uses_0600() {
    let d = Dirs::new();
    let st = FileSecretStore::open(d.store(), d.key()).await.unwrap();
    assert_eq!(mode(&d.root.join("data")), 0o700);
    st.set(&k("account/a1/password"), &s(CANARY)).await.unwrap();
    assert_eq!(
        st.get(&k("account/a1/password"))
            .await
            .unwrap()
            .unwrap()
            .expose(),
        CANARY
    );
    let bytes = std::fs::read(d.store()).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains(CANARY));
    assert!(!text.contains(&b64url(CANARY.as_bytes())));
    assert!(!text.contains(&b64url(&CANARY.as_bytes()[1..])));
    assert!(text.contains("account/a1/password"), "names are visible");
    assert_eq!(mode(&d.store()), 0o600);
    // Reopen with the same key.
    let again = FileSecretStore::open(d.store(), d.key()).await.unwrap();
    assert_eq!(
        again
            .get(&k("account/a1/password"))
            .await
            .unwrap()
            .unwrap()
            .expose(),
        CANARY
    );
    again.delete(&k("account/a1/password")).await.unwrap();
    assert!(
        again
            .get(&k("account/a1/password"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn file_store_refuses_a_group_or_world_readable_key_file() {
    let d = Dirs::new();
    for m in [0o640, 0o644, 0o604, 0o660, 0o606] {
        set_mode(&d.key(), m);
        let e = FileSecretStore::open(d.store(), d.key()).await.unwrap_err();
        assert!(
            matches!(e, SecretStoreError::InsecurePermissions("key file")),
            "{m:o}: {e}"
        );
        assert!(e.to_string().contains("group or others"));
    }
    set_mode(&d.key(), 0o400);
    assert!(FileSecretStore::open(d.store(), d.key()).await.is_ok());
}

#[tokio::test]
async fn file_store_refuses_missing_short_symlinked_or_colocated_key_files() {
    let d = Dirs::new();
    let e = FileSecretStore::open(d.store(), d.root.join("keys/missing"))
        .await
        .unwrap_err();
    assert!(matches!(e, SecretStoreError::KeyFile("not found")));
    let short = d.root.join("keys/short.key");
    write_file(&short, &[7u8; 16], 0o600);
    let e = FileSecretStore::open(d.store(), &short).await.unwrap_err();
    assert!(e.to_string().contains("32 bytes"), "{e}");
    let link = d.root.join("keys/link.key");
    std::os::unix::fs::symlink(d.key(), &link).unwrap();
    let e = FileSecretStore::open(d.store(), &link).await.unwrap_err();
    assert!(
        matches!(e, SecretStoreError::KeyFile("is not a regular file")),
        "{e}"
    );
    // Same directory as the store, and below it.
    let e = FileSecretStore::open(d.root.join("keys/secrets.json"), d.key())
        .await
        .unwrap_err();
    assert!(matches!(e, SecretStoreError::KeyBesideStore), "{e}");
    assert!(e.to_string().contains("beside"));
    std::fs::create_dir_all(d.root.join("data/sub")).unwrap();
    write_file(&d.root.join("data/sub/wrap.key"), &[9u8; 32], 0o600);
    let e = FileSecretStore::open(d.store(), d.root.join("data/sub/wrap.key"))
        .await
        .unwrap_err();
    assert!(matches!(e, SecretStoreError::KeyBesideStore), "{e}");
}

#[tokio::test]
async fn file_store_accepts_hex_and_base64_key_files() {
    let d = Dirs::new();
    let raw = [0x42u8; 32];
    let hex_key = d.root.join("keys/hex.key");
    write_file(
        &hex_key,
        format!("{}\n", support::hex(&raw)).as_bytes(),
        0o600,
    );
    let st = FileSecretStore::open(d.store(), &hex_key).await.unwrap();
    st.set(&k("k"), &s("v")).await.unwrap();
    // The same key in base64url and padded base64 opens the same store.
    let b64 = d.root.join("keys/b64.key");
    write_file(&b64, b64url(&raw).as_bytes(), 0o600);
    let st2 = FileSecretStore::open(d.store(), &b64).await.unwrap();
    assert_eq!(st2.get(&k("k")).await.unwrap().unwrap().expose(), "v");
    let padded = d.root.join("keys/padded.key");
    let std_b64 = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(raw)
    };
    assert_eq!(std_b64.len(), 44);
    write_file(&padded, format!("{std_b64}\n").as_bytes(), 0o600);
    let st3 = FileSecretStore::open(d.store(), &padded).await.unwrap();
    assert_eq!(st3.get(&k("k")).await.unwrap().unwrap().expose(), "v");
}

#[tokio::test]
async fn file_store_refuses_a_wrong_key_and_an_insecure_store_file() {
    let d = Dirs::new();
    let st = FileSecretStore::open(d.store(), d.key()).await.unwrap();
    st.set(&k("k"), &s("v")).await.unwrap();
    let other = d.root.join("keys/other.key");
    write_file(&other, &[1u8; 32], 0o600);
    let e = FileSecretStore::open(d.store(), &other).await.unwrap_err();
    assert!(matches!(e, SecretStoreError::Decrypt));
    assert!(e.to_string().contains("decrypted"));
    set_mode(&d.store(), 0o644);
    let e = FileSecretStore::open(d.store(), d.key()).await.unwrap_err();
    assert!(e.to_string().contains("group or others"), "{e}");
}

#[tokio::test]
async fn file_store_binds_the_key_name() {
    let d = Dirs::new();
    let st = FileSecretStore::open(d.store(), d.key()).await.unwrap();
    st.set(&k("a"), &s("value-a")).await.unwrap();
    st.set(&k("b"), &s("value-b")).await.unwrap();
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.store()).unwrap()).unwrap();
    let entries = data["entries"].as_object_mut().unwrap();
    let a = entries["a"].clone();
    let b = entries["b"].clone();
    entries.insert("a".into(), b);
    entries.insert("b".into(), a);
    write_file(&d.store(), &serde_json::to_vec(&data).unwrap(), 0o600);
    assert!(matches!(
        st.get(&k("a")).await,
        Err(SecretStoreError::Decrypt)
    ));
    assert!(matches!(
        st.get(&k("b")).await,
        Err(SecretStoreError::Decrypt)
    ));
}

#[tokio::test]
async fn file_store_detects_tampering_and_corruption() {
    let d = Dirs::new();
    let st = FileSecretStore::open(d.store(), d.key()).await.unwrap();
    st.set(&k("a"), &s("value-a")).await.unwrap();
    let text = std::fs::read_to_string(d.store()).unwrap();
    let mut data: serde_json::Value = serde_json::from_str(&text).unwrap();
    let frame = data["entries"]["a"].as_str().unwrap().to_owned();
    let mut chars: Vec<char> = frame.chars().collect();
    let i = chars.len() / 2;
    chars[i] = if chars[i] == 'A' { 'B' } else { 'A' };
    data["entries"]["a"] = serde_json::Value::String(chars.into_iter().collect());
    write_file(&d.store(), &serde_json::to_vec(&data).unwrap(), 0o600);
    assert!(matches!(
        st.get(&k("a")).await,
        Err(SecretStoreError::Decrypt)
    ));
    for corrupt in [
        &b"not json"[..],
        br#"{"v":2,"entries":{}}"#,
        br#"{"v":1,"entries":{"UPPER":"x"}}"#,
        br#"{"v":1}"#,
    ] {
        write_file(&d.store(), corrupt, 0o600);
        assert!(matches!(
            st.get(&k("a")).await,
            Err(SecretStoreError::Corrupt(_))
        ));
    }
}

#[tokio::test]
async fn file_store_writes_atomically_under_concurrency() {
    let d = Dirs::new();
    let st = Arc::new(FileSecretStore::open(d.store(), d.key()).await.unwrap());
    let mut tasks = Vec::new();
    for i in 0..40 {
        let st = st.clone();
        tasks.push(tokio::spawn(async move {
            st.set(&k(&format!("k{i}")), &s(&format!("value-{i}")))
                .await
                .unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    for i in 0..40 {
        assert_eq!(
            st.get(&k(&format!("k{i}")))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            format!("value-{i}")
        );
    }
    let leftovers: Vec<_> = std::fs::read_dir(d.root.join("data"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| {
            std::path::Path::new(n)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tmp"))
        })
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    serde_json::from_slice::<serde_json::Value>(&std::fs::read(d.store()).unwrap()).unwrap();
}

#[tokio::test]
async fn a_failed_write_leaves_the_previous_file_intact() {
    let d = Dirs::new();
    let st = FileSecretStore::open(d.store(), d.key()).await.unwrap();
    st.set(&k("k"), &s("v1")).await.unwrap();
    let before = std::fs::read(d.store()).unwrap();
    set_mode(&d.root.join("data"), 0o500); // the temporary file cannot be created
    assert!(st.set(&k("k"), &s("v2")).await.is_err());
    set_mode(&d.root.join("data"), 0o700);
    assert_eq!(std::fs::read(d.store()).unwrap(), before);
    assert_eq!(st.get(&k("k")).await.unwrap().unwrap().expose(), "v1");
}

/* ------------------------------------------------------------ key material */

#[test]
fn key_material_is_three_independent_values_created_once() {
    let root = TempDir::new("keys");
    let keys = root.join("keys");
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let (a, origin) = KeyMaterial::load_or_create_in_dir(&keys, &data).unwrap();
    assert_eq!(origin, KeyMaterialOrigin::Created);
    assert_eq!(mode(&keys), 0o700);
    for f in ["database.key", "blob.key", "server-secret.key"] {
        assert_eq!(mode(&keys.join(f)), 0o600, "{f}");
        assert_eq!(std::fs::read(keys.join(f)).unwrap().len(), 32);
    }
    assert_ne!(a.database_key.expose(), a.blob_key.expose());
    assert_ne!(a.database_key.expose(), a.server_secret.expose());
    assert_ne!(a.blob_key.expose(), a.server_secret.expose());
    assert_eq!(format!("{a:?}"), "KeyMaterial(<redacted>)");

    let (b, origin) = KeyMaterial::load_or_create_in_dir(&keys, &data).unwrap();
    assert_eq!(origin, KeyMaterialOrigin::Loaded);
    assert_eq!(a.database_key.expose(), b.database_key.expose());
    assert_eq!(a.blob_key.expose(), b.blob_key.expose());
    assert_eq!(a.server_secret.expose(), b.server_secret.expose());
    // Purpose keys are stable, separated and not the secret itself.
    assert_eq!(
        a.derive("csrf").unwrap().expose(),
        b.derive("csrf").unwrap().expose()
    );
    assert_ne!(
        a.derive("csrf").unwrap().expose(),
        a.derive("webauthn-user-handle").unwrap().expose()
    );
    assert_ne!(a.derive("csrf").unwrap().expose(), a.server_secret.expose());
}

#[test]
fn key_material_refuses_unsafe_layouts_and_partial_state() {
    let root = TempDir::new("keys");
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    // Inside the data directory, equal to it, or containing it.
    for bad in [data.join("keys"), data.clone(), root.path().to_path_buf()] {
        assert!(matches!(
            KeyMaterial::load_or_create_in_dir(&bad, &data),
            Err(KeyMaterialError::KeysBesideData)
        ));
    }
    let keys = root.join("keys");
    KeyMaterial::load_or_create_in_dir(&keys, &data).unwrap();
    set_mode(&keys.join("blob.key"), 0o644);
    assert!(matches!(
        KeyMaterial::load_or_create_in_dir(&keys, &data),
        Err(KeyMaterialError::File {
            name: "blob.key",
            ..
        })
    ));
    set_mode(&keys.join("blob.key"), 0o600);
    std::fs::remove_file(keys.join("blob.key")).unwrap();
    assert!(matches!(
        KeyMaterial::load_or_create_in_dir(&keys, &data),
        Err(KeyMaterialError::Incomplete)
    ));
    // A missing server secret alone is recreated.
    let keys2 = root.join("keys2");
    let (first, _) = KeyMaterial::load_or_create_in_dir(&keys2, &data).unwrap();
    std::fs::remove_file(keys2.join("server-secret.key")).unwrap();
    let (second, origin) = KeyMaterial::load_or_create_in_dir(&keys2, &data).unwrap();
    assert_eq!(origin, KeyMaterialOrigin::Created);
    assert_eq!(first.database_key.expose(), second.database_key.expose());
    assert_ne!(first.server_secret.expose(), second.server_secret.expose());
    // An open key directory is refused.
    set_mode(&keys2, 0o755);
    assert!(matches!(
        KeyMaterial::load_or_create_in_dir(&keys2, &data),
        Err(KeyMaterialError::File {
            name: "key directory",
            ..
        })
    ));
}

#[test]
fn key_material_from_parts_requires_independent_values() {
    let a = Key32::from_bytes([1; 32]);
    let b = Key32::from_bytes([2; 32]);
    assert!(KeyMaterial::from_parts(a.clone(), b.clone(), Key32::from_bytes([3; 32])).is_ok());
    assert!(matches!(
        KeyMaterial::from_parts(a.clone(), b, a),
        Err(KeyMaterialError::NotIndependent)
    ));
    let g = KeyMaterial::generate().unwrap();
    assert!(KeyMaterial::from_parts(g.database_key, g.blob_key, g.server_secret).is_ok());
}
