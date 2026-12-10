//! The local AI settings row: off by default, validated, replaced whole,
//! and unreadable content falls back to "off".
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::open_test_store;
use offtray_contracts::ai::{AiSettings, DEFAULT_AI_ENDPOINT};
use offtray_storage::StorageError;

#[tokio::test]
async fn ai_settings_default_off_and_round_trip() {
    let t = open_test_store().await;
    t.w(|tx| {
        let d = tx.ai_settings().get()?;
        assert!(!d.enabled);
        assert_eq!(d.endpoint, DEFAULT_AI_ENDPOINT);
        assert_eq!(d.model, None);
        let s = AiSettings {
            enabled: true,
            endpoint: "http://[::1]:11434".into(),
            model: Some("synthetic-model:8b".into()),
        };
        tx.ai_settings().set(&s)?;
        assert_eq!(tx.ai_settings().get()?, s);
        assert!(matches!(
            tx.ai_settings().set(&AiSettings {
                endpoint: "x".repeat(101),
                ..s.clone()
            }),
            Err(StorageError::Validation(_))
        ));
        assert_eq!(tx.ai_settings().get()?, s);
        Ok(())
    })
    .await;
}
