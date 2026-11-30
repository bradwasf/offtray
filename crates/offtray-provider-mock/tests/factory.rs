//! `MockProviderFactory`: preset, setup, profiles and config validation.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use common::{FixedClock, MemoryState, cancel, context, now};
use offtray_contracts::Validate;
use offtray_contracts::api::{
    CreateAccountRequest, GmailAccountRequest, MockAccountRequest, MockDataset,
};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{ProviderFactory, ProviderSetupContext, SecretJson};
use offtray_provider_mock::{
    AccountProfile, MOCK_PRESET_ID, MockAccountConfig, MockFactoryOptions, MockProviderFactory,
    Persona,
};
use offtray_testkit::conformance::{Mirror, run_sync_from};
use offtray_testkit::fixtures::load_demo;
use serde_json::json;

fn setup_ctx() -> ProviderSetupContext {
    ProviderSetupContext {
        cancel: cancel(),
        clock: Arc::new(FixedClock(Mutex::new(now()))),
        authorization: None,
    }
}

fn mock_request(dataset: MockDataset, name: Option<&str>) -> CreateAccountRequest {
    CreateAccountRequest::Mock(MockAccountRequest {
        display_name: name.map(str::to_owned),
        dataset,
    })
}

#[test]
fn offers_one_labelled_demo_preset() {
    let f = MockProviderFactory::default();
    assert_eq!(f.kind(), ProviderKind::Mock);
    let presets = f.presets();
    assert_eq!(presets.len(), 1);
    assert_eq!(presets[0].id, MOCK_PRESET_ID);
    assert!(presets[0].name.contains("Demo"));
    assert!(presets[0].validate().is_ok());
    assert!(presets[0].imap.is_none() && presets[0].smtp.is_none());
}

#[tokio::test]
async fn setup_hands_out_profiles_in_order() {
    let f = MockProviderFactory::default();
    let first = f
        .setup(&mock_request(MockDataset::Demo, None), &setup_ctx())
        .await
        .unwrap();
    let second = f
        .setup(
            &mock_request(MockDataset::Demo, Some("Work demo")),
            &setup_ctx(),
        )
        .await
        .unwrap();
    let c1: MockAccountConfig = serde_json::from_value(first.config.clone()).unwrap();
    let c2: MockAccountConfig = serde_json::from_value(second.config.clone()).unwrap();
    assert_eq!(
        (c1.persona, c1.model),
        (Persona::Personal, MailboxModel::Labels)
    );
    assert_eq!(
        (c2.persona, c2.model),
        (Persona::Work, MailboxModel::Folders)
    );
    assert_eq!(
        first.config,
        json!({"dataset": "demo", "persona": "personal", "model": "labels", "seed": "offtray-demo-v1"})
    );
    assert_eq!(first.display_name, "Demo (Personal)");
    assert_eq!(second.display_name, "Work demo");
    assert_eq!(
        first.email_address,
        load_demo("personal").unwrap().owner.address
    );
    assert_eq!(
        second.email_address,
        load_demo("work").unwrap().owner.address
    );
    assert_eq!(first.credentials, SecretJson::new(json!({})));
    assert_eq!(first.preset_id.as_deref(), Some(MOCK_PRESET_ID));
    // The host decides where to continue after a restart.
    f.set_next_profile_index(1);
    let again = f
        .setup(&mock_request(MockDataset::Empty, None), &setup_ctx())
        .await
        .unwrap();
    let c3: MockAccountConfig = serde_json::from_value(again.config).unwrap();
    assert_eq!(c3.persona, Persona::Work);
    assert_eq!(c3.dataset, MockDataset::Empty);
    // Custom profiles and the large dataset.
    let custom = MockProviderFactory::new(MockFactoryOptions {
        profiles: vec![AccountProfile {
            persona: Persona::Work,
            model: MailboxModel::Labels,
        }],
        large_count: 1234,
        ..MockFactoryOptions::default()
    });
    let large = custom
        .setup(&mock_request(MockDataset::Large, None), &setup_ctx())
        .await
        .unwrap();
    assert_eq!(
        large.config,
        json!({"dataset": "large", "persona": "work", "model": "labels", "seed": "offtray-demo-v1", "count": 1234})
    );
}

#[tokio::test]
async fn setup_rejects_other_or_invalid_requests() {
    let f = MockProviderFactory::default();
    let gmail = CreateAccountRequest::Gmail(GmailAccountRequest {
        authorization_id: "x".into(),
        display_name: None,
    });
    assert_eq!(
        f.setup(&gmail, &setup_ctx()).await.unwrap_err().category,
        ErrorCategory::Permanent
    );
    let empty_name = mock_request(MockDataset::Demo, Some(""));
    assert_eq!(
        f.setup(&empty_name, &setup_ctx())
            .await
            .unwrap_err()
            .category,
        ErrorCategory::Permanent
    );
    let ctx = setup_ctx();
    ctx.cancel.cancel();
    assert!(
        f.setup(&mock_request(MockDataset::Demo, None), &ctx)
            .await
            .unwrap_err()
            .is_cancelled()
    );
}

#[test]
fn create_adapter_validates_config_and_credentials() {
    let f = MockProviderFactory::default();
    let clock = Arc::new(FixedClock(Mutex::new(now())));
    let state = Arc::new(MemoryState::default());
    let bad_configs = [
        json!({}),
        json!({"dataset": "demo", "persona": "personal", "model": "labels"}),
        json!({"dataset": "demo", "persona": "nobody", "model": "labels", "seed": "s"}),
        json!({"dataset": "demo", "persona": "work", "model": "tree", "seed": "s"}),
        json!({"dataset": "demo", "persona": "work", "model": "labels", "seed": ""}),
        json!({"dataset": "demo", "persona": "work", "model": "labels", "seed": "s", "count": 5}),
        json!({"dataset": "large", "persona": "work", "model": "labels", "seed": "s"}),
        json!({"dataset": "large", "persona": "work", "model": "labels", "seed": "s", "count": 0}),
        json!({"dataset": "large", "persona": "work", "model": "labels", "seed": "s", "count": 100_001}),
        json!({"dataset": "demo", "persona": "work", "model": "labels", "seed": "s", "extra": true}),
    ];
    for config in bad_configs {
        let err = f
            .create_adapter(context(config.clone(), Arc::clone(&state), clock.clone()))
            .unwrap_err();
        assert_eq!(err.category, ErrorCategory::Permanent, "{config}");
    }
    let mut with_secret = context(
        json!({"dataset": "demo", "persona": "work", "model": "labels", "seed": "s"}),
        Arc::clone(&state),
        clock.clone(),
    );
    with_secret.credentials = SecretJson::new(json!({"password": "x"}));
    assert!(f.create_adapter(with_secret).is_err());
    let ok = f
        .create_adapter(context(
            json!({"dataset": "large", "persona": "work", "model": "folders", "seed": "s", "count": 50}),
            state,
            clock,
        ))
        .unwrap();
    assert_eq!(ok.kind(), ProviderKind::Mock);
    assert_eq!(ok.capabilities().mailbox_model, MailboxModel::Folders);
    assert!(ok.tls_info().is_none());
}

#[tokio::test]
async fn end_to_end_setup_create_connect_sync() {
    let f = MockProviderFactory::default();
    for dataset in [MockDataset::Demo, MockDataset::Empty, MockDataset::Large] {
        let setup = f
            .setup(&mock_request(dataset, None), &setup_ctx())
            .await
            .unwrap();
        let clock = Arc::new(FixedClock(Mutex::new(now())));
        let adapter = f
            .create_adapter(context(
                setup.config.clone(),
                Arc::new(MemoryState::default()),
                clock,
            ))
            .unwrap();
        adapter.connect(&cancel()).await.unwrap();
        let mut mirror = Mirror::new();
        run_sync_from(&*adapter, &mut mirror, None, 500, None, &cancel())
            .await
            .unwrap();
        let expected = if dataset == MockDataset::Large {
            10_000
        } else {
            0
        };
        if dataset == MockDataset::Demo {
            assert!(mirror.messages.len() > 90);
        } else {
            assert_eq!(mirror.messages.len(), expected, "{dataset:?}");
        }
        assert!(!mirror.mailboxes.is_empty());
        let ids = adapter.list_identities(&cancel()).await.unwrap();
        assert_eq!(ids.iter().filter(|i| i.is_default).count(), 1);
        adapter.disconnect(&cancel()).await;
    }
}
