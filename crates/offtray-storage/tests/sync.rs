//! Threading, conversation merges, atomic sync batches, sync state, mailbox
//! reset (UIDVALIDITY), re-keying and the adapter-state store.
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

use common::{HOUR, at, folders_account, identity, labels_account, msg, open_test_store};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::capabilities::TlsInfo;
use offtray_contracts::domain::{
    DraftKind, MailboxKind, MailboxRole, Priority, SyncPhase, SyncProgress,
};
use offtray_contracts::ids::OperationId;
use offtray_contracts::provider::{AdapterStateStore, ProviderMessageFlags, SyncChange};
use offtray_storage::repos::drafts::NewDraft;
use offtray_storage::repos::messages::{AttachmentInput, BodyInput, UpsertOptions};
use offtray_storage::repos::queues::NewMutation;
use offtray_storage::repos::sync::{AppliedChange, SyncStatePatch};
use offtray_storage::{StorageError, StoreAdapterState};

fn up() -> UpsertOptions {
    UpsertOptions::default()
}

#[tokio::test]
async fn groups_by_provider_thread_key_within_an_account_only() {
    let t = open_test_store().await;
    t.w(|tx| {
        let a = labels_account(tx, "a");
        let b = labels_account(tx, "b");
        let m1 = tx
            .messages()
            .upsert(&a, &msg("x1").thread("t1").build(), &up())?;
        let m2 = tx
            .messages()
            .upsert(&a, &msg("x2").thread("t1").build(), &up())?;
        let m3 = tx
            .messages()
            .upsert(&b, &msg("x3").thread("t1").build(), &up())?;
        assert_eq!(m2.conversation_id, m1.conversation_id);
        assert_ne!(m3.conversation_id, m1.conversation_id);
        assert_eq!(
            tx.conversations().find_by_thread_key(&a, "t1")?,
            Some(m1.conversation_id)
        );
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn threads_by_headers_child_before_parent_and_merges_bridges() {
    let t = open_test_store().await;
    let (root, lone, bridge, f) = t
        .w(|tx| {
            let f = folders_account(tx, "f");
            let other = folders_account(tx, "other");
            let child = tx.messages().upsert(
                &f,
                &msg("c")
                    .message_id("<child@example.com>")
                    .in_reply_to("<root@example.com>")
                    .build(),
                &up(),
            )?;
            let root = tx.messages().upsert(
                &f,
                &msg("r").message_id("<root@example.com>").build(),
                &up(),
            )?;
            assert_eq!(root.conversation_id, child.conversation_id);
            let lone = tx.messages().upsert(
                &f,
                &msg("l").message_id("<lone@example.com>").build(),
                &up(),
            )?;
            assert_ne!(lone.conversation_id, root.conversation_id);
            let bridge = tx.messages().upsert(
                &f,
                &msg("b")
                    .message_id("<bridge@example.com>")
                    .in_reply_to("<lone@example.com>")
                    .references(&["<root@example.com>", "<lone@example.com>"])
                    .build(),
                &up(),
            )?;
            // The same Message-ID in another account never joins.
            let foreign = tx.messages().upsert(
                &other,
                &msg("o").message_id("<root@example.com>").build(),
                &up(),
            )?;
            assert_ne!(foreign.conversation_id, root.conversation_id);
            assert!(
                tx.conversations()
                    .find_by_message_ids(&other, &["<child@example.com>"])?
                    .is_empty()
            );
            Ok((root, lone, bridge, f))
        })
        .await;
    // The oldest conversation survives; the other is merged into it and deleted.
    assert_eq!(bridge.conversation_id, root.conversation_id);
    let (rc, lc) = (root.conversation_id.clone(), lone.conversation_id.clone());
    t.r(move |rx| {
        assert_eq!(rx.conversations().get(&rc, None)?.unwrap().message_count, 4);
        assert!(rx.conversations().get(&lc, None)?.is_none());
        Ok(())
    })
    .await;
    let _ = f;
}

#[tokio::test]
async fn full_references_list_finds_descendants_when_an_ancestor_arrives_late() {
    let t = open_test_store().await;
    t.w(|tx| {
        let f = folders_account(tx, "f");
        // Grandchild first: it references the root only through References.
        let gc = tx.messages().upsert(
            &f,
            &msg("gc")
                .message_id("<gc@example.com>")
                .in_reply_to("<child@example.com>")
                .references(&["<root@example.com>", "<child@example.com>"])
                .build(),
            &up(),
        )?;
        // The root arrives later with no headers pointing anywhere: found
        // through the stored References of the grandchild.
        let root = tx.messages().upsert(
            &f,
            &msg("root").message_id("<root@example.com>").build(),
            &up(),
        )?;
        assert_eq!(root.conversation_id, gc.conversation_id);
        // A sibling that only shares the ancestor joins too.
        let sib = tx.messages().upsert(
            &f,
            &msg("sib")
                .message_id("<sib@example.com>")
                .references(&["<root@example.com>"])
                .build(),
            &up(),
        )?;
        assert_eq!(sib.conversation_id, gc.conversation_id);
        // Hostile: a huge References list is capped in the index but kept in full.
        let many: Vec<String> = (0..1000).map(|i| format!("<r{i}@example.com>")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let big = tx.messages().upsert(
            &f,
            &msg("big")
                .message_id("<big@example.com>")
                .references(&refs)
                .build(),
            &up(),
        )?;
        let late = tx.messages().upsert(
            &f,
            &msg("late").message_id("<r999@example.com>").build(),
            &up(),
        )?;
        assert_eq!(late.conversation_id, big.conversation_id);
        let first = tx.messages().upsert(
            &f,
            &msg("first").message_id("<r0@example.com>").build(),
            &up(),
        )?;
        assert_eq!(first.conversation_id, big.conversation_id);
        Ok(())
    })
    .await;
    let raw = t.raw();
    assert!(common::count(&raw, "SELECT count(*) FROM message_refs") <= 200 + 10);
    let refs_len: i64 = raw
        .query_row(
            "SELECT json_array_length(references_json) FROM messages WHERE provider_key = 'big'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(refs_len, 1000);
}

#[tokio::test]
async fn merging_keeps_pins_priority_snoozes_and_drafts() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    let (x, _y) = t
        .w(move |tx| {
            let f = folders_account(tx, "f");
            let ident = tx
                .accounts()
                .set_identities(&f, &[identity("me@example.org")])?
                .remove(0);
            let x = tx
                .messages()
                .upsert(&f, &msg("x").build(), &up())?
                .conversation_id;
            let ym = tx.messages().upsert(&f, &msg("y").build(), &up())?;
            let y = ym.conversation_id.clone();
            tx.conversations().set_pinned(&y, true, None)?;
            tx.conversations().set_priority(&y, Priority::High, None)?;
            tx.snoozes().snooze(&y, at(now + 1_000_000), "UTC", None)?;
            let mut d = NewDraft::new(f.clone(), DraftKind::Reply, ident.id);
            d.in_reply_to_message_id = Some(ym.message_id);
            let draft = tx.drafts().create(d)?;
            tx.conversations().merge(&f, &x, std::slice::from_ref(&y))?;
            assert_eq!(
                tx.drafts().get(&draft.id, None)?.unwrap().conversation_id,
                Some(x.clone())
            );
            let c = folders_account(tx, "c");
            let z = tx
                .messages()
                .upsert(&c, &msg("z").build(), &up())?
                .conversation_id;
            assert!(matches!(
                tx.conversations().merge(&f, &x, &[z]),
                Err(StorageError::NotFound("conversation"))
            ));
            Ok((x, y))
        })
        .await;
    let s = t
        .r(move |rx| rx.conversations().get(&x, None))
        .await
        .unwrap();
    assert_eq!(s.message_count, 2);
    assert!(s.pinned);
    assert_eq!(s.priority, Priority::High);
    assert!(s.snoozed_until.is_some());
    assert_eq!(s.draft_count, 1);
}

#[tokio::test]
async fn commits_changes_and_the_cursor_together_or_neither() {
    let t = open_test_store().await;
    let a = t.w(|tx| Ok(labels_account(tx, "a"))).await;
    let a2 = a.clone();
    t.store
        .commit_sync_batch(a.clone(), "cursor-1".into(), None, move |tx| {
            tx.messages()
                .upsert(&a2, &msg("b1").build(), &up())
                .map(|_| ())
        })
        .await
        .unwrap();
    let a2 = a.clone();
    let failed: Result<(), StorageError> = t
        .store
        .commit_sync_batch(
            a.clone(),
            "cursor-2".into(),
            Some(SyncProgress {
                done: 5,
                total: Some(10),
            }),
            move |tx| {
                tx.messages().upsert(&a2, &msg("b2").build(), &up())?;
                Err(StorageError::InvalidState("adapter failed mid-batch"))
            },
        )
        .await;
    assert!(matches!(failed, Err(StorageError::InvalidState(_))));
    let a2 = a.clone();
    t.r(move |rx| {
        assert_eq!(rx.sync().cursor(&a2)?, Some("cursor-1".to_owned()));
        assert!(rx.messages().id_by_key(&a2, "b2")?.is_none());
        assert!(rx.messages().id_by_key(&a2, "b1")?.is_some());
        assert_eq!(rx.sync().state(&a2)?.progress, None);
        Ok(())
    })
    .await;
    // Applying provider changes through the batch primitive.
    let a2 = a.clone();
    let applied = t
        .store
        .commit_sync_batch(
            a.clone(),
            "cursor-3".into(),
            Some(SyncProgress {
                done: 3,
                total: None,
            }),
            move |tx| {
                let changes = vec![
                    SyncChange::MailboxUpsert {
                        mailbox: common::mailbox("Label_new", MailboxKind::Label, None),
                    },
                    SyncChange::MessageUpsert {
                        message: Box::new(msg("c1").build()),
                    },
                    SyncChange::MessageFlags {
                        key: "c1".into(),
                        flags: ProviderMessageFlags {
                            seen: true,
                            ..ProviderMessageFlags::default()
                        },
                    },
                    SyncChange::MessageMailboxes {
                        key: "c1".into(),
                        add: vec!["Label_new".into()],
                        remove: vec!["INBOX".into()],
                    },
                    SyncChange::MessageRemove { key: "b1".into() },
                    SyncChange::MessageRemove { key: "nope".into() },
                    SyncChange::MailboxReset {
                        mailbox_key: "Label_new".into(),
                    },
                    SyncChange::MailboxRemove {
                        mailbox_key: "Label_new".into(),
                    },
                ];
                let mut out = Vec::new();
                for c in &changes {
                    out.push(tx.sync().apply(&a2, c)?);
                }
                Ok::<_, StorageError>(out)
            },
        )
        .await
        .unwrap();
    assert!(matches!(applied[1], AppliedChange::MessageUpserted(ref r) if r.created));
    assert_eq!(applied[2], AppliedChange::MessageUpdated(true));
    assert_eq!(applied[4], AppliedChange::MessageRemoved(true));
    assert_eq!(applied[5], AppliedChange::MessageRemoved(false));
    assert_eq!(applied[7], AppliedChange::MailboxRemoved(true));
    let a2 = a.clone();
    t.r(move |rx| {
        assert_eq!(rx.sync().cursor(&a2)?, Some("cursor-3".to_owned()));
        assert_eq!(
            rx.sync().state(&a2)?.progress,
            Some(SyncProgress {
                done: 3,
                total: None
            })
        );
        let m = rx.messages().id_by_key(&a2, "c1")?.unwrap();
        let s = rx.messages().get(&m, None)?.unwrap();
        assert!(!s.unread && s.mailbox_ids.is_empty());
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn sync_state_maps_onto_the_contracts() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    let a = t
        .w(move |tx| {
            let a = labels_account(tx, "a");
            tx.messages()
                .upsert(&a, &msg("m").received(1_748_736_000_000).build(), &up())?;
            tx.sync().update(
                &a,
                &SyncStatePatch {
                    phase: Some(SyncPhase::Incremental),
                    last_success_at: Some(Some(at(now))),
                    error_category: Some(None),
                    error_message: Some(Some("x".repeat(900))),
                    tls: Some(Some(TlsInfo {
                        protocol: "TLSv1.3".into(),
                        cipher: "TLS_AES_256_GCM_SHA384".into(),
                        key_exchange_group: Some("X25519MLKEM768".into()),
                        post_quantum: true,
                    })),
                    coverage_complete: Some(true),
                    ..SyncStatePatch::default()
                },
            )?;
            Ok(a)
        })
        .await;
    let a2 = a.clone();
    let (st, account) = t
        .r(move |rx| {
            Ok((
                rx.sync().state(&a2)?,
                rx.accounts().to_account(&a2)?.unwrap(),
            ))
        })
        .await;
    assert_eq!(st.phase, SyncPhase::Incremental);
    assert_eq!(st.last_success_at, Some(at(now)));
    assert_eq!(st.error_message.as_deref().map(str::len), Some(500));
    assert_eq!(st.pending_mutations, 0);
    assert!(st.coverage.complete);
    assert_eq!(st.coverage.message_count, 1);
    assert_eq!(st.coverage.oldest_synced_at, Some(at(1_748_736_000_000)));
    assert!(st.tls.as_ref().unwrap().post_quantum);
    assert_eq!(account.sync.phase, SyncPhase::Incremental);
    // The contracts' own validation accepts what storage produced.
    use offtray_contracts::validate::Validate;
    account.validate().unwrap();
}

#[tokio::test]
async fn mailbox_reset_drops_locations_but_preserves_app_local_data() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    let (f, conv, plain_conv, draft_id, mutation_id, archived) = t
        .w(move |tx| {
            let f = folders_account(tx, "f");
            let ident = tx
                .accounts()
                .set_identities(&f, &[identity("me@example.org")])?
                .remove(0);
            let kept = tx.messages().upsert(
                &f,
                &msg("INBOX:1:10").message_id("<keep@example.org>").build(),
                &up(),
            )?;
            let plain = tx.messages().upsert(
                &f,
                &msg("INBOX:1:11").message_id("<plain@example.org>").build(),
                &up(),
            )?;
            let archived = tx.messages().upsert(
                &f,
                &msg("Archive:5:1").mailboxes(&["Archive"]).build(),
                &up(),
            )?;
            let conv = kept.conversation_id.clone();
            tx.conversations().set_pinned(&conv, true, None)?;
            tx.snoozes().snooze(&conv, at(now + HOUR), "UTC", None)?;
            let mut d = NewDraft::new(f.clone(), DraftKind::Reply, ident.id);
            d.in_reply_to_message_id = Some(kept.message_id.clone());
            d.in_reply_to_rfc_id = Some("<keep@example.org>".into());
            let draft = tx.drafts().create(d)?;
            let m = tx.mutations().enqueue(&NewMutation {
                operation_id: OperationId::new("op-reset").unwrap(),
                account_id: f.clone(),
                kind: "archive".into(),
                payload: serde_json::json!({ "keys": ["INBOX:1:10"] }),
                undo: None,
                conversation_ids: vec![conv.clone()],
                not_before: None,
            })?;
            Ok((
                f,
                conv,
                plain.conversation_id,
                draft.id,
                m.id,
                archived.message_id,
            ))
        })
        .await;
    let f2 = f.clone();
    let removed = t
        .w(move |tx| tx.mailboxes().drop_all_locations(&f2, "INBOX"))
        .await;
    assert_eq!(removed, 2);
    let (f2, c2, p2, d2, m2, ar2) = (
        f.clone(),
        conv.clone(),
        plain_conv,
        draft_id,
        mutation_id,
        archived,
    );
    t.r(move |rx| {
        assert!(rx.messages().id_by_key(&f2, "INBOX:1:10")?.is_none());
        assert_eq!(rx.messages().id_by_key(&f2, "Archive:5:1")?, Some(ar2));
        // The plain conversation had no app-local data and is gone.
        assert!(rx.conversations().account_of(&p2)?.is_none());
        // App-local data is intact.
        assert_eq!(
            rx.drafts().get(&d2, None)?.unwrap().conversation_id,
            Some(c2.clone())
        );
        assert_eq!(
            rx.drafts()
                .threading(&d2, None)?
                .unwrap()
                .in_reply_to_rfc_id
                .as_deref(),
            Some("<keep@example.org>")
        );
        assert!(rx.snoozes().active(&c2)?.is_some());
        assert_eq!(
            rx.mutations().get(&m2)?.unwrap().conversation_ids,
            vec![c2.clone()]
        );
        let inbox = rx.mailboxes().id_by_key(&f2, "INBOX")?.unwrap();
        let mb = rx.mailboxes().get(&inbox, None)?.unwrap();
        assert_eq!((mb.total_count, mb.unread_count), (0, 0));
        Ok(())
    })
    .await;
    // The adapter re-reports the message under its new UIDVALIDITY: it rejoins.
    let f2 = f.clone();
    let again = t
        .w(move |tx| {
            tx.messages().upsert(
                &f2,
                &msg("INBOX:2:10").message_id("<keep@example.org>").build(),
                &up(),
            )
        })
        .await;
    assert_eq!(again.conversation_id, conv);
    let s = t
        .r(move |rx| rx.conversations().get(&conv, None))
        .await
        .unwrap();
    assert!(s.pinned);
    assert_eq!(s.message_count, 1);
}

#[tokio::test]
async fn a_labels_reset_drops_memberships_without_deleting_messages() {
    let t = open_test_store().await;
    let (mid, cid) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let m = tx.messages().upsert(
                &a,
                &msg("m").mailboxes(&["INBOX", "Label_work"]).build(),
                &up(),
            )?;
            tx.mailboxes().drop_all_locations(&a, "INBOX")?;
            Ok((m.message_id, m.conversation_id))
        })
        .await;
    let ids = t.r(move |rx| rx.messages().mailbox_ids(&mid)).await;
    assert_eq!(ids.len(), 1);
    let done = t
        .store
        .list_conversations(ConversationListQuery {
            view: Some(ViewId::Done),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        done.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
        vec![cid]
    );
}

#[tokio::test]
async fn re_keying_keeps_row_body_attachments_and_app_local_links() {
    let t = open_test_store().await;
    let (f, m, draft) = t
        .w(|tx| {
            let f = folders_account(tx, "f");
            let ident = tx
                .accounts()
                .set_identities(&f, &[identity("me@example.org")])?
                .remove(0);
            let m = tx.messages().upsert(&f, &msg("INBOX:1:7").build(), &up())?;
            tx.messages().put_body(
                &m.message_id,
                &BodyInput {
                    text: Some("body text".into()),
                    raw_headers: Some("X: y".into()),
                    ..BodyInput::default()
                },
                None,
            )?;
            tx.messages().set_attachments(
                &m.message_id,
                &[AttachmentInput {
                    filename: "a.pdf".into(),
                    mime_type: "application/pdf".into(),
                    size_bytes: 10,
                    inline: false,
                    content_id: None,
                    part_ref: "2".into(),
                    preview: offtray_contracts::domain::AttachmentPreview::Pdf,
                    blob_id: None,
                }],
                None,
            )?;
            let mut d = NewDraft::new(f.clone(), DraftKind::Reply, ident.id);
            d.in_reply_to_message_id = Some(m.message_id.clone());
            let draft = tx.drafts().create(d)?;
            // The destination copy was already synced before the move outcome arrived.
            tx.messages().upsert(
                &f,
                &msg("Archive:3:99").mailboxes(&["Archive"]).build(),
                &up(),
            )?;
            let id = tx.messages().rekey(
                &f,
                "INBOX:1:7",
                "Archive:3:99",
                Some(&["Archive".to_owned()]),
            )?;
            assert_eq!(id, Some(m.message_id.clone()));
            Ok((f, m, draft.id))
        })
        .await;
    let mid = m.message_id.clone();
    t.r(move |rx| {
        assert_eq!(
            rx.messages().id_by_key(&f, "Archive:3:99")?,
            Some(mid.clone())
        );
        assert!(rx.messages().id_by_key(&f, "INBOX:1:7")?.is_none());
        assert_eq!(
            rx.messages().body(&mid, None)?.unwrap().text.as_deref(),
            Some("body text")
        );
        let summary = rx.messages().get(&mid, None)?.unwrap();
        assert_eq!(summary.attachments.len(), 1);
        assert_eq!(
            rx.drafts()
                .get(&draft, None)?
                .unwrap()
                .in_reply_to_message_id,
            Some(mid.clone())
        );
        let done = rx.conversations().list(&ConversationListQuery {
            view: Some(ViewId::Done),
            ..ConversationListQuery::default()
        })?;
        assert!(done.items.iter().any(|i| i.id == m.conversation_id));
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn removing_a_folder_removes_copies_and_a_label_only_memberships() {
    let t = open_test_store().await;
    t.w(|tx| {
        let f = folders_account(tx, "f");
        tx.messages()
            .upsert(&f, &msg("P:1").mailboxes(&["Projects"]).build(), &up())?;
        assert!(tx.mailboxes().remove(&f, "Projects")?);
        assert!(tx.messages().id_by_key(&f, "P:1")?.is_none());
        let a = labels_account(tx, "a");
        let m = tx.messages().upsert(
            &a,
            &msg("L").mailboxes(&["Label_work", "INBOX"]).build(),
            &up(),
        )?;
        tx.mailboxes().remove(&a, "Label_work")?;
        assert_eq!(tx.messages().mailbox_ids(&m.message_id)?.len(), 1);
        assert!(!tx.mailboxes().remove(&a, "nope")?);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn reports_unknown_mailbox_keys_instead_of_failing() {
    let t = open_test_store().await;
    let r = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            tx.messages().upsert(
                &a,
                &msg("u").mailboxes(&["INBOX", "CATEGORY_UPDATES"]).build(),
                &up(),
            )
        })
        .await;
    assert_eq!(r.unknown_mailbox_keys, vec!["CATEGORY_UPDATES".to_owned()]);
}

#[tokio::test]
async fn adapter_state_store_round_trips_and_is_purged_with_the_account() {
    let t = open_test_store().await;
    let a = t.w(|tx| Ok(labels_account(tx, "a"))).await;
    let state = StoreAdapterState::new(t.store.clone(), a.clone());
    assert_eq!(state.load().await.unwrap(), None);
    state.save("{\"snapshot\":1}".to_owned()).await.unwrap();
    assert_eq!(
        state.load().await.unwrap().as_deref(),
        Some("{\"snapshot\":1}")
    );
    let a2 = a.clone();
    t.w(move |tx| tx.accounts().delete(&a2)).await;
    assert_eq!(state.load().await.unwrap(), None);
    assert!(state.save("x".to_owned()).await.is_err());
}

#[tokio::test]
async fn mailbox_role_listing_and_lookup() {
    let t = open_test_store().await;
    t.w(|tx| {
        let f = folders_account(tx, "f");
        let archive = tx.mailboxes().by_role(&f, MailboxRole::Archive)?.unwrap();
        assert_eq!(archive.name, "Archive");
        assert_eq!(tx.mailboxes().list(Some(&f))?.len(), 7);
        assert_eq!(
            tx.mailboxes().key_of(&archive.id, Some(&f))?.unwrap().1,
            "Archive"
        );
        Ok(())
    })
    .await;
}
