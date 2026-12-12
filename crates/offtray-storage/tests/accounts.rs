//! Accounts: contracts mapping, refusal of credentials in config, and the
//! full purge on deletion (rows, FTS entries, blob files).
#![allow(
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::assert_is_empty,
    clippy::struct_excessive_bools,
    clippy::let_unit_value,
    clippy::ignored_unit_patterns,
    clippy::duration_suboptimal_units,
    clippy::case_sensitive_file_extension_comparisons
)]

mod common;

use common::{
    DAY, at, caps, count, files_in, identity, labels_account, msg, new_account, open_test_store,
};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind};
use offtray_contracts::domain::DraftKind;
use offtray_contracts::ids::OperationId;
use offtray_contracts::search::SearchFilter;
use offtray_storage::repos::accounts::AccountPatch;
use offtray_storage::repos::drafts::NewDraft;
use offtray_storage::repos::messages::{BodyInput, UpsertOptions};
use offtray_storage::repos::queues::{InitialSendStatus, NewMutation, NewSendJob};
use offtray_storage::{BlobKind, StorageError};

#[tokio::test]
async fn maps_onto_the_contracts_account() {
    let t = open_test_store().await;
    t.w(|tx| {
        let a = labels_account(tx, "alpha");
        let mut alias = identity("alias@example.com");
        alias.is_default = false;
        alias.provider_confirmed = false;
        tx.accounts()
            .set_identities(&a, &[identity("alpha@example.com"), alias])?;
        let acct = tx.accounts().to_account(&a)?.unwrap();
        assert_eq!(acct.provider, ProviderKind::Mock);
        assert_eq!(acct.display_name, "alpha");
        assert_eq!(acct.capabilities, caps(MailboxModel::Labels));
        assert_eq!(
            acct.identities
                .iter()
                .map(|i| i.address.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha@example.com", "alias@example.com"]
        );
        let updated = tx.accounts().update(
            &a,
            AccountPatch {
                paused: Some(true),
                color_index: Some(3),
                ..AccountPatch::default()
            },
        )?;
        assert!(updated.paused);
        assert_eq!(updated.color_index, 3);
        assert!(matches!(
            tx.accounts().update(
                &a,
                AccountPatch {
                    color_index: Some(8),
                    ..AccountPatch::default()
                }
            ),
            Err(StorageError::Validation(_))
        ));
        // Identities are replaced by provider key.
        tx.accounts()
            .set_identities(&a, &[identity("alpha@example.com")])?;
        assert_eq!(tx.accounts().identities(&a)?.len(), 1);
        use offtray_contracts::validate::Validate;
        tx.accounts().to_account(&a)?.unwrap().validate().unwrap();
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn refuses_credentials_in_the_provider_config() {
    let t = open_test_store().await;
    for config in [
        serde_json::json!({ "imap": { "host": "imap.example.org", "password": "nope" } }),
        serde_json::json!({ "oauth": { "refresh_token": "x" } }),
        serde_json::json!({ "list": [{ "apiKey": "x" }] }),
        serde_json::json!({ "Client-Secret": "x" }),
    ] {
        let r = t
            .store
            .transaction(move |tx| {
                let mut na = new_account(ProviderKind::ImapSmtp, "x", MailboxModel::Folders);
                na.config = config;
                tx.accounts().create(na)
            })
            .await;
        assert!(matches!(r, Err(StorageError::Validation(_))));
    }
}

#[tokio::test]
async fn deleting_an_account_purges_everything_and_leaves_others_intact() {
    let t = open_test_store().await;
    let canary = format!(
        "PURGECANARY{}",
        common::hex(&common::random_key())[..10].to_owned()
    );
    let now = t.clock.ms();
    let c2 = canary.clone();
    let (a, b, msgs) = t
        .w(move |tx| {
            let a = labels_account(tx, "doomed");
            let b = labels_account(tx, "survivor");
            tx.accounts()
                .set_identities(&a, &[identity("doomed@example.com")])?;
            let mut msgs = Vec::new();
            for i in 0..20 {
                let r = tx.messages().upsert(
                    &a,
                    &msg(&format!("d{i}")).subject(&format!("{c2} {i}")).build(),
                    &UpsertOptions::default(),
                )?;
                tx.messages().put_body(
                    &r.message_id,
                    &BodyInput {
                        text: Some(format!("{c2} body")),
                        html: Some(format!("<b>{c2}</b>")),
                        raw_headers: Some("X: 1".into()),
                        ..BodyInput::default()
                    },
                    None,
                )?;
                msgs.push(r);
            }
            let first = msgs[0].conversation_id.clone();
            tx.conversations().set_pinned(&first, true, None)?;
            tx.snoozes().snooze(&first, at(now + DAY), "UTC", None)?;
            tx.mutations().enqueue(&NewMutation {
                operation_id: OperationId::new("op").unwrap(),
                account_id: a.clone(),
                kind: "archive".into(),
                payload: serde_json::json!({}),
                undo: None,
                conversation_ids: vec![first],
                not_before: None,
            })?;
            tx.sync().set_cursor(&a, Some("cursor-a"))?;
            tx.adapter_state().set(&a, "state")?;
            let kept = tx.messages().upsert(
                &b,
                &msg("kept").subject(&format!("{c2} survivor")).build(),
                &UpsertOptions::default(),
            )?;
            tx.messages().put_body(
                &kept.message_id,
                &BodyInput {
                    text: Some(format!("{c2} survivor body")),
                    ..BodyInput::default()
                },
                None,
            )?;
            Ok((a, b, msgs))
        })
        .await;
    // Raw blobs for every doomed message and a draft attachment.
    for (i, m) in msgs.iter().enumerate() {
        let blob = t
            .store
            .put_blob(
                Some(a.clone()),
                BlobKind::RawMessage,
                format!("{canary} raw {i}").into_bytes(),
            )
            .await
            .unwrap();
        let mid = m.message_id.clone();
        t.w(move |tx| tx.messages().set_raw_blob(&mid, Some(&blob.id), None))
            .await;
    }
    let a2 = a.clone();
    let draft = t
        .w(move |tx| {
            let ident = tx.accounts().identities(&a2)?.remove(0);
            tx.drafts()
                .create(NewDraft::new(a2.clone(), DraftKind::New, ident.id))
        })
        .await;
    t.store
        .add_draft_attachment(
            draft.id.clone(),
            None,
            "f".into(),
            "text/plain".into(),
            canary.clone().into_bytes(),
        )
        .await
        .unwrap();
    let a2 = a.clone();
    let did = draft.id.clone();
    t.w(move |tx| {
        tx.outbox().create(&NewSendJob {
            idempotency_key: OperationId::new("send").unwrap(),
            account_id: a2.clone(),
            draft_id: Some(did),
            send_at: tx.now(),
            status: InitialSendStatus::Scheduled,
            subject: "s".into(),
            recipient_count: 1,
            identity_id: None,
            rfc_message_id: None,
            raw_blob_id: None,
            envelope: None,
        })
    })
    .await;
    let blob_files_before = files_in(&t.data_dir.join("blobs")).len();
    assert_eq!(blob_files_before, 21);
    let search = |s: &common::TestStore, term: String| {
        let store = s.store.clone();
        async move {
            store
                .read(move |rx| {
                    rx.search().search(
                        &SearchFilter {
                            text: vec![term],
                            ..SearchFilter::default()
                        },
                        None,
                        None,
                        100,
                    )
                })
                .await
                .unwrap()
                .items
                .into_iter()
                .map(|i| i.account_id)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        search(&t, canary.clone())
            .await
            .iter()
            .filter(|x| **x == a)
            .count(),
        20
    );

    let a2 = a.clone();
    assert!(t.w(move |tx| tx.accounts().delete(&a2)).await);

    let raw = t.raw();
    let a2 = a.clone();
    t.r(move |rx| {
        assert!(rx.accounts().get(&a2)?.is_none());
        assert_eq!(rx.sync().cursor(&a2)?, None);
        assert!(rx.drafts().list(Some(&a2))?.is_empty());
        assert!(rx.outbox().list(Some(&a2), true)?.is_empty());
        assert_eq!(rx.mutations().counts(Some(&a2))?.queued, 0);
        assert!(rx.snoozes().list_active(Some(&a2))?.is_empty());
        assert!(rx.mailboxes().list(Some(&a2))?.is_empty());
        assert!(rx.adapter_state().get(&a2)?.is_none());
        assert_eq!(rx.blobs().usage(Some(&a2))?.count, 0);
        assert_eq!(rx.blobs().usage(None)?.count, 0);
        assert!(
            rx.correspondents()
                .ranked("sender", Some(&a2), 10)?
                .is_empty()
        );
        Ok(())
    })
    .await;
    assert_eq!(search(&t, canary.clone()).await, vec![b.clone()]);
    let all = t
        .store
        .list_conversations(ConversationListQuery {
            view: Some(ViewId::All),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    assert!(all.items.iter().all(|i| i.account_id == b));
    for (sql, n) in [
        ("SELECT count(*) FROM messages", 1),
        ("SELECT count(*) FROM message_bodies", 1),
        ("SELECT count(*) FROM conversations", 1),
        ("SELECT count(*) FROM message_tombstones", 0),
        ("SELECT count(*) FROM message_refs", 0),
        ("SELECT count(*) FROM conversation_meta", 0),
        ("SELECT count(*) FROM draft_attachments", 0),
        ("SELECT count(*) FROM pending_mutation_conversations", 0),
        ("SELECT count(*) FROM blobs", 0),
        ("SELECT count(*) FROM identities", 0),
        // FTS: only the survivor's row can match any term.
        (
            "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH '\"body\"'",
            1,
        ),
    ] {
        assert_eq!(count(&raw, sql), n, "{sql}");
    }
    // Every blob file of the account is gone from disk.
    assert!(files_in(&t.data_dir.join("blobs")).is_empty());
    let a2 = a.clone();
    assert!(!t.w(move |tx| tx.accounts().delete(&a2)).await);
}

/// Re-authorising an account replaces its config and clears its error
/// state in place: every local row (messages, pins, snoozes, drafts,
/// identities, the cursor, name and colour) stays, and a config carrying a
/// credential is still refused.
#[tokio::test]
async fn a_new_config_keeps_every_local_row() {
    use offtray_contracts::domain::SyncPhase;
    use offtray_contracts::errors::ErrorCategory;
    use offtray_storage::repos::sync::SyncStatePatch;

    let t = open_test_store().await;
    let now = t.clock.ms();
    let (a, conv, draft) = t
        .w(move |tx| {
            let a = labels_account(tx, "restored");
            tx.accounts()
                .set_identities(&a, &[identity("restored@example.com")])?;
            let mut first = None;
            for i in 0..5 {
                let r = tx.messages().upsert(
                    &a,
                    &msg(&format!("r{i}")).build(),
                    &UpsertOptions::default(),
                )?;
                first.get_or_insert(r.conversation_id);
            }
            let conv = first.unwrap();
            tx.conversations().set_pinned(&conv, true, None)?;
            tx.snoozes().snooze(&conv, at(now + DAY), "UTC", None)?;
            tx.sync().set_cursor(&a, Some("cursor-r"))?;
            tx.accounts().update(
                &a,
                AccountPatch {
                    display_name: Some("Renamed".into()),
                    color_index: Some(5),
                    ..AccountPatch::default()
                },
            )?;
            tx.sync().update(
                &a,
                &SyncStatePatch {
                    phase: Some(SyncPhase::AuthRequired),
                    error_category: Some(Some(ErrorCategory::Auth)),
                    error_message: Some(Some("Sign in again.".into())),
                    ..SyncStatePatch::default()
                },
            )?;
            let ident = tx.accounts().identities(&a)?.remove(0);
            let draft = tx
                .drafts()
                .create(NewDraft::new(a.clone(), DraftKind::New, ident.id))?;
            Ok((a, conv, draft.id))
        })
        .await;
    let before = t
        .r({
            let a = a.clone();
            move |rx| rx.accounts().to_account(&a)
        })
        .await
        .unwrap();

    let a2 = a.clone();
    t.w(move |tx| {
        tx.accounts().update(
            &a2,
            AccountPatch {
                config: Some(serde_json::json!({ "server": "renewed", "smtpUsername": "x" })),
                ..AccountPatch::default()
            },
        )?;
        tx.sync().update(
            &a2,
            &SyncStatePatch {
                phase: Some(SyncPhase::Incremental),
                next_retry_at: Some(None),
                error_category: Some(None),
                error_message: Some(None),
                ..SyncStatePatch::default()
            },
        )
    })
    .await;

    let a2 = a.clone();
    let c2 = conv.clone();
    let d2 = draft.clone();
    t.r(move |rx| {
        let record = rx.accounts().get(&a2)?.unwrap();
        assert_eq!(record.config["server"], "renewed");
        let after = rx.accounts().to_account(&a2)?.unwrap();
        assert_eq!(after.id, before.id);
        assert_eq!(after.display_name, "Renamed");
        assert_eq!(after.color_index, 5);
        assert_eq!(after.created_at, before.created_at);
        assert_eq!(after.identities, before.identities);
        assert_eq!(after.sync.phase, SyncPhase::Incremental);
        assert_eq!(after.sync.error_category, None);
        assert_eq!(after.sync.error_message, None);
        assert_eq!(
            after.sync.coverage.message_count,
            before.sync.coverage.message_count
        );
        assert_eq!(after.sync.coverage.message_count, 5);
        assert_eq!(rx.sync().cursor(&a2)?.as_deref(), Some("cursor-r"));
        let c = rx.conversations().get(&c2, None)?.unwrap();
        assert!(c.pinned);
        assert!(c.snoozed_until.is_some());
        assert!(rx.drafts().get(&d2, None)?.is_some());
        Ok(())
    })
    .await;

    // A credential still never lands in the config.
    let a2 = a.clone();
    let r = t
        .store
        .transaction(move |tx| {
            tx.accounts().update(
                &a2,
                AccountPatch {
                    config: Some(serde_json::json!({ "password": "nope" })),
                    ..AccountPatch::default()
                },
            )
        })
        .await;
    assert!(matches!(r, Err(StorageError::Validation(_))), "{r:?}");
}
