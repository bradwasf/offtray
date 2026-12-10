//! Mutations, drafts, SMTP submission and IDLE against the fakes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use std::time::Duration;

use bytes::Bytes;
use common::{Harness, Profile, USER, cancel, changes, drain, upserts};
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    ChangeWait, Envelope, MutableFlag, MutationItemStatus, ProviderAdapter, ProviderMutation,
    SaveDraftRequest, SendRequest, SendStatus, SentCopy,
};
use offtray_provider_imap::ImapSmtpAdapter;
use offtray_provider_imap::keys::{mailbox_key, message_key};
use offtray_testkit_protocols::{
    FlagMode, RcptFault, SmtpFaults, SmtpReply, SyntheticMessage, TlsMode,
};

const NO_MOVE: &[&str] = &["MOVE"];
const NO_MOVE_NO_UIDPLUS: &[&str] = &["MOVE", "UIDPLUS"];

/// Seeds `count` inbox messages and returns a synced adapter with their keys (by UID).
async fn inbox(h: &Harness, count: i64) -> (ImapSmtpAdapter, Vec<String>) {
    h.seed("INBOX", count, 0).await;
    let adapter = h.connected().await;
    let mut keys: Vec<_> = upserts(&changes(&drain(&adapter, None, None, 100).await))
        .into_iter()
        .map(|m| m.key)
        .collect();
    keys.sort_by_key(|k| k.rsplit(':').next().unwrap().parse::<u32>().unwrap());
    (adapter, keys)
}

fn status(
    items: &[offtray_contracts::provider::MutationItemOutcome],
    key: &str,
) -> MutationItemStatus {
    items.iter().find(|i| i.key == key).unwrap().status
}

#[tokio::test]
async fn set_flags_uses_silent_uid_store_is_idempotent_and_reports_missing() {
    let h = harness!(Profile::full());
    let (adapter, keys) = inbox(&h, 3).await;
    h.fakes
        .imap_remove_message(&h.imap, "INBOX", 3)
        .await
        .unwrap();
    let first = adapter
        .mutate(
            &ProviderMutation::SetFlags {
                keys: keys.clone(),
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(status(&first.items, &keys[0]), MutationItemStatus::Applied);
    assert_eq!(status(&first.items, &keys[2]), MutationItemStatus::NotFound);
    assert!(
        h.messages("INBOX")
            .await
            .iter()
            .all(|m| m.has_flag("\\Seen"))
    );
    assert!(
        h.commands("UID STORE")
            .await
            .iter()
            .all(|c| c.args.contains("+FLAGS.SILENT"))
    );
    let again = adapter
        .mutate(
            &ProviderMutation::SetFlags {
                keys: vec![keys[0].clone()],
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(again.items[0].status, MutationItemStatus::Noop);
    let swap = adapter
        .mutate(
            &ProviderMutation::SetFlags {
                keys: vec![keys[0].clone()],
                add: vec![MutableFlag::Flagged],
                remove: vec![MutableFlag::Seen],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(swap.items[0].status, MutationItemStatus::Applied);
    assert_eq!(h.messages("INBOX").await[0].flags, vec!["\\Flagged"]);
    h.finish().await;
}

#[tokio::test]
async fn a_key_from_an_old_uidvalidity_is_not_found() {
    let h = harness!(Profile::full());
    let (adapter, keys) = inbox(&h, 1).await;
    h.reset_folder("INBOX").await;
    let result = adapter
        .mutate(
            &ProviderMutation::SetFlags {
                keys: keys.clone(),
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(result.items[0].status, MutationItemStatus::NotFound);
    h.finish().await;
}

#[tokio::test]
async fn archive_uses_uid_move_with_copyuid_and_is_idempotent() {
    let h = harness!(Profile::full());
    let (adapter, keys) = inbox(&h, 2).await;
    let result = adapter
        .mutate(&ProviderMutation::Archive { keys: keys.clone() }, &cancel())
        .await
        .unwrap();
    let archive_uv = h
        .fakes
        .imap_folders(&h.imap)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.path == "Archive")
        .unwrap()
        .uid_validity;
    for (i, item) in result.items.iter().enumerate() {
        assert_eq!(item.status, MutationItemStatus::Applied);
        assert_eq!(
            item.new_mailbox_key.as_deref(),
            Some(mailbox_key("Archive").as_str())
        );
        assert_eq!(
            item.new_key.as_deref(),
            Some(message_key("Archive", archive_uv, u32::try_from(i + 1).unwrap()).as_str())
        );
    }
    assert!(h.messages("INBOX").await.is_empty());
    assert_eq!(h.messages("Archive").await.len(), 2);
    assert_eq!(h.commands("UID MOVE").await.len(), 1);
    // Retrying with the old keys: gone from the source folder.
    let retry = adapter
        .mutate(&ProviderMutation::Archive { keys: keys.clone() }, &cancel())
        .await
        .unwrap();
    assert!(
        retry
            .items
            .iter()
            .all(|i| i.status == MutationItemStatus::NotFound)
    );
    // Already in the target folder: noop.
    let new_key = result.items[0].new_key.clone().unwrap();
    let noop = adapter
        .mutate(
            &ProviderMutation::Archive {
                keys: vec![new_key.clone()],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(noop.items[0].status, MutationItemStatus::Noop);
    let restored = adapter
        .mutate(
            &ProviderMutation::RestoreToInbox {
                keys: vec![new_key],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(restored.items[0].status, MutationItemStatus::Applied);
    assert_eq!(
        restored.items[0].new_mailbox_key.as_deref(),
        Some(mailbox_key("INBOX").as_str())
    );
    h.finish().await;
}

#[tokio::test]
async fn trash_and_spam_move_and_never_delete() {
    let h = harness!(Profile::full());
    let (adapter, keys) = inbox(&h, 2).await;
    adapter
        .mutate(
            &ProviderMutation::Trash {
                keys: vec![keys[0].clone()],
            },
            &cancel(),
        )
        .await
        .unwrap();
    adapter
        .mutate(
            &ProviderMutation::Spam {
                keys: vec![keys[1].clone()],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(h.messages("Trash").await.len(), 1);
    assert_eq!(h.messages("Junk").await.len(), 1);
    assert!(h.commands("UID EXPUNGE").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn moves_to_an_explicit_folder_and_fails_cleanly_for_an_unknown_one() {
    let h = harness!(Profile::full());
    h.fakes
        .imap_create_folder(&h.imap, "Receipts", None, true)
        .await
        .unwrap();
    let (adapter, keys) = inbox(&h, 1).await;
    let ok = adapter
        .mutate(
            &ProviderMutation::Move {
                keys: keys.clone(),
                to_mailbox_key: mailbox_key("Receipts"),
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(ok.items[0].status, MutationItemStatus::Applied);
    let missing = adapter
        .mutate(
            &ProviderMutation::Move {
                keys: vec![ok.items[0].new_key.clone().unwrap()],
                to_mailbox_key: mailbox_key("Nope"),
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(missing.items[0].status, MutationItemStatus::Failed);
    assert_eq!(
        missing.items[0].error.as_ref().unwrap().category,
        ErrorCategory::NotFound
    );
    h.finish().await;
}

#[tokio::test]
async fn without_move_uses_copy_deleted_and_uid_expunge_of_exactly_those_uids() {
    let h = harness!(Profile {
        disable: NO_MOVE.to_vec(),
        ..Profile::full()
    });
    let (adapter, keys) = inbox(&h, 3).await;
    // An unrelated message already flagged \Deleted by another client must survive.
    h.fakes
        .imap_set_flags(&h.imap, "INBOX", 3, &["\\Deleted"], FlagMode::Set)
        .await
        .unwrap();
    let result = adapter
        .mutate(
            &ProviderMutation::Archive {
                keys: vec![keys[0].clone()],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(result.items[0].status, MutationItemStatus::Applied);
    assert!(result.items[0].new_key.as_deref().unwrap().ends_with(":1"));
    assert_eq!(h.commands("UID COPY").await.len(), 1);
    assert_eq!(
        h.commands("UID EXPUNGE")
            .await
            .iter()
            .map(|c| c.args.clone())
            .collect::<Vec<_>>(),
        ["1"]
    );
    assert_eq!(
        h.messages("INBOX")
            .await
            .iter()
            .map(|m| m.uid)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert_eq!(h.messages("Archive").await.len(), 1);
    h.finish().await;
}

#[tokio::test]
async fn without_move_and_uidplus_refuses_with_unsupported() {
    let h = harness!(Profile {
        disable: NO_MOVE_NO_UIDPLUS.to_vec(),
        ..Profile::full()
    });
    h.fakes
        .imap_create_folder(&h.imap, "Receipts", None, true)
        .await
        .unwrap();
    let (adapter, keys) = inbox(&h, 2).await;
    h.fakes
        .imap_set_flags(&h.imap, "INBOX", 2, &["\\Deleted"], FlagMode::Set)
        .await
        .unwrap();
    assert!(!adapter.capabilities().r#move);
    for mutation in [
        ProviderMutation::Move {
            keys: vec![keys[0].clone()],
            to_mailbox_key: mailbox_key("Receipts"),
        },
        ProviderMutation::Trash {
            keys: vec![keys[0].clone()],
        },
        ProviderMutation::Archive {
            keys: vec![keys[0].clone()],
        },
    ] {
        let err = adapter.mutate(&mutation, &cancel()).await.unwrap_err();
        assert_eq!(err.category, ErrorCategory::Unsupported);
    }
    assert_eq!(h.messages("INBOX").await.len(), 2);
    assert!(h.commands("UID COPY").await.is_empty());
    assert!(h.commands("UID STORE").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn without_copyuid_reports_the_move_without_a_new_key() {
    let h = harness!(Profile {
        capabilities: Some(vec!["IMAP4rev1", "AUTH=PLAIN", "MOVE", "SPECIAL-USE"]),
        ..Profile::full()
    });
    let (adapter, keys) = inbox(&h, 1).await;
    let result = adapter
        .mutate(&ProviderMutation::Archive { keys }, &cancel())
        .await
        .unwrap();
    assert_eq!(result.items[0].status, MutationItemStatus::Applied);
    assert_eq!(result.items[0].new_key, None);
    assert_eq!(
        result.items[0].new_mailbox_key.as_deref(),
        Some(mailbox_key("Archive").as_str())
    );
    h.finish().await;
}

#[tokio::test]
async fn a_missing_archive_folder_is_unsupported_and_remove_mailbox_is_unsupported() {
    let h = harness!(Profile::full());
    h.fakes
        .imap_delete_folder(&h.imap, "Archive")
        .await
        .unwrap();
    let (adapter, keys) = inbox(&h, 1).await;
    assert!(!adapter.capabilities().archive);
    let err = adapter
        .mutate(&ProviderMutation::Archive { keys: keys.clone() }, &cancel())
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Unsupported);
    let err = adapter
        .mutate(
            &ProviderMutation::RemoveMailbox {
                keys: keys.clone(),
                mailbox_key: mailbox_key("INBOX"),
            },
            &cancel(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Unsupported);
    assert_eq!(h.messages("INBOX").await.len(), 1);
    assert!(h.commands("UID STORE").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn add_mailbox_copies_into_a_folder_with_copyuid_and_needs_uidplus() {
    let h = harness!(Profile::full());
    h.fakes
        .imap_create_folder(&h.imap, "Receipts", None, true)
        .await
        .unwrap();
    let (adapter, keys) = inbox(&h, 1).await;
    let result = adapter
        .mutate(
            &ProviderMutation::AddMailbox {
                keys: keys.clone(),
                mailbox_key: mailbox_key("Receipts"),
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(result.items[0].status, MutationItemStatus::Applied);
    assert!(
        result.items[0]
            .new_key
            .as_ref()
            .is_some_and(|k| *k != keys[0])
    );
    assert_eq!(h.messages("INBOX").await.len(), 1);
    assert_eq!(h.messages("Receipts").await.len(), 1);
    h.finish().await;

    let h = harness!(Profile {
        disable: vec!["UIDPLUS"],
        ..Profile::full()
    });
    let (adapter, keys) = inbox(&h, 1).await;
    assert!(!adapter.capabilities().copy);
    let err = adapter
        .mutate(
            &ProviderMutation::AddMailbox {
                keys,
                mailbox_key: mailbox_key("Archive"),
            },
            &cancel(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Unsupported);
    assert!(h.messages("Archive").await.is_empty());
    h.finish().await;
}

fn draft(subject: &str) -> Bytes {
    Bytes::from(
        SyntheticMessage::new(subject)
            .message_id(&format!("<{}@example.test>", subject.replace(' ', "-")))
            .to_bytes(),
    )
}

#[tokio::test]
async fn drafts_save_with_draft_flag_replace_and_delete() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    let first = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("draft one"),
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert!(h.messages("Drafts").await[0].has_flag("\\Draft"));
    let second = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("draft two"),
                replace_key: Some(first.key.clone()),
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_ne!(second.key, first.key);
    assert_eq!(
        h.messages("Drafts")
            .await
            .iter()
            .map(|m| m.uid)
            .collect::<Vec<_>>(),
        [2]
    );
    let commands: Vec<String> = h
        .all_commands()
        .await
        .into_iter()
        .map(|c| c.command)
        .collect();
    let last_append = commands.iter().rposition(|c| c == "APPEND").unwrap();
    let last_expunge = commands.iter().rposition(|c| c == "UID EXPUNGE").unwrap();
    assert!(last_append < last_expunge);
    adapter.delete_draft(&second.key, &cancel()).await.unwrap();
    assert!(h.messages("Drafts").await.is_empty());
    adapter.delete_draft(&second.key, &cancel()).await.unwrap(); // idempotent
    adapter.delete_draft("garbage", &cancel()).await.unwrap();
    h.finish().await;
}

#[tokio::test]
async fn drafts_are_appended_as_seen_drafts() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    assert!(adapter.capabilities().server_drafts);
    adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("flags"),
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap();
    let stored = h.messages("Drafts").await;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].has_flag("\\Draft") && stored[0].has_flag("\\Seen"));
    h.finish().await;
}

#[tokio::test]
async fn replacing_a_draft_expunges_only_its_own_uid() {
    let h = harness!(Profile::full());
    // Another client left a message marked \Deleted in Drafts: a plain
    // EXPUNGE would remove it too.
    let other = SyntheticMessage::new("other client").message_id("<other@example.test>");
    let other_uid = h.deliver("Drafts", &other, &["\\Draft", "\\Deleted"]).await;
    let adapter = h.connected().await;
    let first = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("own one"),
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap();
    let second = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("own two"),
                replace_key: Some(first.key.clone()),
            },
            &cancel(),
        )
        .await
        .unwrap();
    let uids: Vec<u32> = h.messages("Drafts").await.iter().map(|m| m.uid).collect();
    assert_eq!(uids.len(), 2);
    assert!(uids.contains(&other_uid));
    let expunges: Vec<String> = h
        .commands("UID EXPUNGE")
        .await
        .into_iter()
        .map(|c| c.args)
        .collect();
    assert_eq!(expunges.len(), 1, "exactly one UID EXPUNGE");
    assert!(!expunges[0].contains(&other_uid.to_string()));
    adapter.delete_draft(&second.key, &cancel()).await.unwrap();
    let left: Vec<u32> = h.messages("Drafts").await.iter().map(|m| m.uid).collect();
    assert_eq!(left, [other_uid]);
    h.finish().await;
}

#[tokio::test]
async fn a_failed_removal_of_the_replaced_copy_is_finished_by_a_retry() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    let first = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("before crash"),
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap();
    // The new copy is stored, then removing the old one fails (as if the
    // connection died between APPEND and UID EXPUNGE).
    h.fakes
        .imap_inject_fault(
            &h.imap,
            &offtray_testkit_protocols::Fault::new(
                "UID EXPUNGE",
                offtray_testkit_protocols::FaultAction::no("UNAVAILABLE"),
            ),
        )
        .await
        .unwrap();
    let second = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("after crash"),
                replace_key: Some(first.key.clone()),
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(h.messages("Drafts").await.len(), 2, "nothing was lost");
    // The engine's delete queue retries the old key; a second retry is a no-op.
    adapter.delete_draft(&first.key, &cancel()).await.unwrap();
    adapter.delete_draft(&first.key, &cancel()).await.unwrap();
    let left = h.messages("Drafts").await;
    assert_eq!(left.len(), 1);
    assert_eq!(
        second.key,
        message_key("Drafts", drafts_uid_validity(&h).await, left[0].uid)
    );
    h.finish().await;
}

async fn drafts_uid_validity(h: &Harness) -> u32 {
    h.fakes
        .imap_folders(&h.imap)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.path == "Drafts")
        .unwrap()
        .uid_validity
}

#[tokio::test]
async fn without_uidplus_drafts_stay_local_and_nothing_is_removed() {
    let h = harness!(Profile {
        capabilities: Some(vec!["IMAP4rev1", "AUTH=PLAIN", "MOVE", "SPECIAL-USE"]),
        ..Profile::full()
    });
    let existing = SyntheticMessage::new("made elsewhere").message_id("<elsewhere@example.test>");
    let uid = h.deliver("Drafts", &existing, &["\\Draft"]).await;
    let adapter = h.connected().await;
    assert!(!adapter.capabilities().server_drafts);
    let err = adapter
        .save_draft(
            SaveDraftRequest {
                raw: draft("no uidplus"),
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Unsupported);
    assert!(h.commands("APPEND").await.is_empty());
    // A delete is refused rather than replaced by a MOVE or a plain EXPUNGE.
    let key = message_key("Drafts", drafts_uid_validity(&h).await, uid);
    let err = adapter.delete_draft(&key, &cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Unsupported);
    assert_eq!(h.messages("Drafts").await.len(), 1);
    assert!(h.messages("Trash").await.is_empty());
    assert!(h.commands("UID MOVE").await.is_empty());
    assert!(h.commands("UID EXPUNGE").await.is_empty());
    assert!(
        h.commands("UID STORE")
            .await
            .iter()
            .all(|c| !c.args.contains("Deleted"))
    );
    h.finish().await;
}

#[tokio::test]
async fn delete_draft_refuses_a_non_draft() {
    let h = harness!(Profile::full());
    let (adapter, keys) = inbox(&h, 1).await;
    let err = adapter.delete_draft(&keys[0], &cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Conflict);
    assert_eq!(h.messages("INBOX").await.len(), 1);
    h.finish().await;
}

/* ---------------------------------------------------------------- send */

fn send_request() -> SendRequest {
    // The engine has already removed the Bcc header; Bcc recipients are only in the envelope.
    let raw = SyntheticMessage::new("Hello")
        .from(&format!("Test User <{USER}>"))
        .to(&["to@example.test"])
        .message_id("<send-1@example.test>")
        .body("Line one\n.leading dot line\nLast line");
    SendRequest {
        raw: Bytes::from(raw.to_bytes()),
        envelope: Envelope {
            from: USER.to_owned(),
            to: vec![
                "to@example.test".to_owned(),
                "hidden@example.test".to_owned(),
            ],
        },
        identity_key: "primary".to_owned(),
        draft_key: None,
        message_id: "<send-1@example.test>".to_owned(),
    }
}

async fn appends_to(h: &Harness, folder: &str) -> usize {
    h.commands("APPEND")
        .await
        .iter()
        .filter(|c| c.args.starts_with(&format!("\"{folder}\"")) || c.args.starts_with(folder))
        .count()
}

#[tokio::test]
async fn send_submits_with_bcc_only_in_the_envelope_and_appends_sent_once() {
    let h = harness!(Profile {
        smtp_mode: TlsMode::Starttls,
        ..Profile::full()
    });
    let adapter = h.connected().await;
    let request = send_request();
    let outcome = adapter.send(request.clone(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Accepted);
    assert_eq!(outcome.sent_copy, SentCopy::Appended);
    assert!(outcome.rejected_recipients.is_empty() && outcome.error.is_none());
    let sent = h.sent_envelopes().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].mail_from.as_deref(), Some(USER));
    assert_eq!(sent[0].rcpt_to, ["to@example.test", "hidden@example.test"]);
    assert!(sent[0].secure);
    // Dot-stuffing round-trips: the sink receives exactly the message.
    let received = sent[0].raw();
    assert_eq!(
        String::from_utf8_lossy(&received).trim_end(),
        String::from_utf8_lossy(&request.raw).trim_end()
    );
    assert!(!String::from_utf8_lossy(&received).contains("hidden@example.test"));
    let auth = h.fakes.smtp_auth_log(&h.smtp).await.unwrap();
    assert!(auth.len() == 1 && auth[0].success && auth[0].secure);
    assert_eq!(appends_to(&h, "Sent").await, 1);
    let copies = h.messages("Sent").await;
    assert_eq!(copies.len(), 1);
    assert!(copies[0].has_flag("\\Seen"));
    h.finish().await;
}

#[tokio::test]
async fn no_append_when_the_provider_saves_the_sent_copy() {
    let mut h = harness!(Profile::full());
    // Every verified preset says `automatic_sent_copy: false`; the code-level
    // switch exercises the other branch.
    h.with_runtime(|r| r.assume_automatic_sent_copy = true);
    let adapter = h.connected().await;
    assert!(adapter.capabilities().automatic_sent_copy);
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Accepted);
    assert_eq!(outcome.sent_copy, SentCopy::Provider);
    assert!(h.commands("APPEND").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn the_draft_is_removed_after_an_accepted_send() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    let saved = adapter
        .save_draft(
            SaveDraftRequest {
                raw: send_request().raw,
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap();
    let mut request = send_request();
    request.draft_key = Some(saved.key);
    assert_eq!(
        adapter.send(request, &cancel()).await.unwrap().status,
        SendStatus::Accepted
    );
    assert!(h.messages("Drafts").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn a_failed_sent_append_never_fails_an_accepted_send() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    h.fakes
        .imap_inject_fault(
            &h.imap,
            &offtray_testkit_protocols::Fault::new(
                "APPEND",
                offtray_testkit_protocols::FaultAction::no("OVERQUOTA"),
            )
            .times(5),
        )
        .await
        .unwrap();
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Accepted);
    assert_eq!(outcome.sent_copy, SentCopy::None);
    assert_eq!(h.commands("APPEND").await.len(), 1, "no retry");
    h.finish().await;
}

#[tokio::test]
async fn smtp_rejection_classes() {
    let cases: Vec<(&str, SmtpFaults, ErrorCategory)> = vec![
        (
            "MAIL 550",
            SmtpFaults {
                mail_from: Some(SmtpReply::code(550)),
                ..SmtpFaults::default()
            },
            ErrorCategory::Permanent,
        ),
        (
            "RCPT 550 (all)",
            SmtpFaults {
                rcpt_to: Some(RcptFault {
                    reply: SmtpReply::code(550),
                    addresses: None,
                    address_contains: None,
                }),
                ..SmtpFaults::default()
            },
            ErrorCategory::Permanent,
        ),
        (
            "RCPT 450",
            SmtpFaults {
                rcpt_to: Some(RcptFault {
                    reply: SmtpReply::code(450),
                    addresses: None,
                    address_contains: None,
                }),
                ..SmtpFaults::default()
            },
            ErrorCategory::Transient,
        ),
        (
            "DATA 554",
            SmtpFaults {
                data: Some(SmtpReply::code(554)),
                ..SmtpFaults::default()
            },
            ErrorCategory::Permanent,
        ),
        (
            "DATA 451",
            SmtpFaults {
                data: Some(SmtpReply::code(451)),
                ..SmtpFaults::default()
            },
            ErrorCategory::Transient,
        ),
    ];
    for (name, faults, category) in cases {
        let h = harness!(Profile::full());
        h.fakes.smtp_set_faults(&h.smtp, &faults).await.unwrap();
        let adapter = h.connected().await;
        let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
        assert_eq!(outcome.status, SendStatus::Rejected, "{name}");
        assert_eq!(outcome.sent_copy, SentCopy::None, "{name}");
        assert_eq!(outcome.error.unwrap().category, category, "{name}");
        assert!(h.commands("APPEND").await.is_empty(), "{name}");
        assert_eq!(
            h.fakes.smtp_stats(&h.smtp).await.unwrap().connection_count,
            1,
            "{name}: no retry"
        );
        h.finish().await;
    }
}

#[tokio::test]
async fn partial_recipient_rejection_is_accepted_with_the_refused_listed() {
    let h = harness!(Profile::full());
    h.fakes
        .smtp_set_faults(
            &h.smtp,
            &SmtpFaults {
                rcpt_to: Some(RcptFault {
                    reply: SmtpReply::code(550),
                    addresses: Some(vec!["hidden@example.test".to_owned()]),
                    address_contains: None,
                }),
                ..SmtpFaults::default()
            },
        )
        .await
        .unwrap();
    let adapter = h.connected().await;
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Accepted);
    assert_eq!(outcome.rejected_recipients, ["hidden@example.test"]);
    assert_eq!(h.sent_envelopes().await[0].rcpt_to, ["to@example.test"]);
    h.finish().await;
}

#[tokio::test]
async fn smtp_auth_failure_is_rejected_auth() {
    let h = harness!(Profile::full());
    h.fakes.smtp_stop(&h.smtp).await.unwrap();
    let smtp = h
        .fakes
        .smtp_start(
            &offtray_testkit_protocols::SmtpStartRequest::new(
                offtray_testkit_protocols::TlsSpec::implicit(&h.pki),
            )
            .users(vec![offtray_testkit_protocols::User::new(
                USER,
                "other-password",
            )]),
        )
        .await
        .unwrap();
    let mut config = h.config();
    config.smtp.port = smtp.port;
    let adapter = h.adapter_with(&config, common::PASSWORD);
    adapter.connect(&cancel()).await.unwrap();
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Rejected);
    assert_eq!(outcome.error.unwrap().category, ErrorCategory::Auth);
    assert!(
        h.fakes
            .smtp_messages(&smtp, false)
            .await
            .unwrap()
            .is_empty()
    );
    h.finish().await;
}

#[tokio::test]
async fn ambiguous_send_is_unknown_and_not_retried() {
    let h = harness!(Profile::full());
    h.fakes
        .smtp_set_faults(
            &h.smtp,
            &SmtpFaults {
                drop_after_data: Some(true),
                ..SmtpFaults::default()
            },
        )
        .await
        .unwrap();
    let adapter = h.connected().await;
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Unknown);
    assert_eq!(outcome.sent_copy, SentCopy::None);
    assert_eq!(outcome.error.unwrap().category, ErrorCategory::Ambiguous);
    assert_eq!(
        h.fakes.smtp_stats(&h.smtp).await.unwrap().connection_count,
        1
    );
    let sent = h.sent_envelopes().await;
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].final_reply_sent);
    assert!(h.commands("APPEND").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn a_timeout_waiting_for_the_final_reply_is_unknown() {
    let mut h = harness!(Profile::full());
    h.with_runtime(|r| r.timeouts.smtp_data = Duration::from_millis(300));
    h.fakes
        .smtp_set_faults(
            &h.smtp,
            &SmtpFaults {
                data_reply_delay_ms: Some(1_500),
                ..SmtpFaults::default()
            },
        )
        .await
        .unwrap();
    let adapter = h.connected().await;
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Unknown);
    assert_eq!(
        h.fakes.smtp_stats(&h.smtp).await.unwrap().connection_count,
        1
    );
    h.finish().await;
}

#[tokio::test]
async fn a_timeout_before_data_is_a_definite_transient_rejection() {
    let mut h = harness!(Profile::full());
    h.with_runtime(|r| r.timeouts.smtp_command = Duration::from_millis(300));
    h.fakes
        .smtp_set_faults(
            &h.smtp,
            &SmtpFaults {
                delay_ms: Some(1_500),
                ..SmtpFaults::default()
            },
        )
        .await
        .unwrap();
    let adapter = h.connected().await;
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Rejected);
    assert_eq!(outcome.error.unwrap().category, ErrorCategory::Transient);
    h.finish().await;
}

#[tokio::test]
async fn a_connection_dropped_during_data_is_never_reported_accepted_and_not_retried() {
    let h = harness!(Profile::full());
    h.fakes
        .smtp_set_faults(
            &h.smtp,
            &SmtpFaults {
                drop_during_data: Some(true),
                ..SmtpFaults::default()
            },
        )
        .await
        .unwrap();
    let adapter = h.connected().await;
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    // Whether the end-of-data marker left before the drop is a matter of
    // timing; either way the outcome is never `accepted` and never retried.
    assert_ne!(outcome.status, SendStatus::Accepted);
    assert_eq!(
        h.fakes.smtp_stats(&h.smtp).await.unwrap().connection_count,
        1
    );
    assert!(h.commands("APPEND").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn refused_identities_and_senders_are_rejected_before_connecting() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    let mut other_identity = send_request();
    other_identity.identity_key = "other".to_owned();
    let mut other_sender = send_request();
    other_sender.envelope.from = "someone@example.org".to_owned();
    let mut bad_recipient = send_request();
    bad_recipient.envelope.to = vec!["bad\r\naddress".to_owned()];
    let mut no_recipient = send_request();
    no_recipient.envelope.to = vec![];
    for request in [other_identity, other_sender, bad_recipient, no_recipient] {
        let outcome = adapter.send(request, &cancel()).await.unwrap();
        assert_eq!(outcome.status, SendStatus::Rejected);
        assert_eq!(outcome.error.unwrap().category, ErrorCategory::Permanent);
    }
    assert_eq!(
        h.fakes.smtp_stats(&h.smtp).await.unwrap().connection_count,
        0
    );
    h.finish().await;
}

/* ---------------------------------------------------------------- IDLE */

#[tokio::test]
async fn idle_reports_new_inbox_mail() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    // A newly opened IDLE connection reports one change (it cannot know what
    // arrived before it listened), then parks.
    assert_eq!(
        adapter.wait_for_changes(&cancel()).await.unwrap(),
        ChangeWait::Changed
    );
    assert!(!h.commands("EXAMINE").await.is_empty());
    assert!(h.commands("IDLE").await.is_empty());
    let token = cancel();
    let waiting = tokio::spawn({
        let adapter = std::sync::Arc::new(adapter);
        let a = std::sync::Arc::clone(&adapter);
        let t = token.clone();
        async move { (a.wait_for_changes(&t).await, adapter) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());
    h.deliver("INBOX", &SyntheticMessage::new("pushed"), &[])
        .await;
    let (result, _adapter) = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap(), ChangeWait::Changed);
    assert!(!h.commands("IDLE").await.is_empty());
    assert!(!h.commands("EXAMINE").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn idle_is_cancellable_promptly() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    assert_eq!(
        adapter.wait_for_changes(&cancel()).await.unwrap(),
        ChangeWait::Changed
    );
    let token = cancel();
    let child = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        child.cancel();
    });
    let started = std::time::Instant::now();
    let err = adapter.wait_for_changes(&token).await.unwrap_err();
    assert!(err.is_cancelled());
    assert!(started.elapsed() < Duration::from_secs(1));
    h.finish().await;
}

#[tokio::test]
async fn idle_is_unsupported_without_the_capability() {
    let h = harness!(Profile {
        disable: vec!["IDLE"],
        ..Profile::full()
    });
    let adapter = h.connected().await;
    assert_eq!(
        adapter.wait_for_changes(&cancel()).await.unwrap(),
        ChangeWait::Unsupported
    );
    h.finish().await;
}

#[tokio::test]
async fn idle_keepalive_reissues_and_reconnects_after_a_drop() {
    let mut h = harness!(Profile::full());
    h.with_runtime(|r| r.idle_keepalive = Duration::from_millis(100));
    let adapter = h.connected().await;
    assert_eq!(
        adapter.wait_for_changes(&cancel()).await.unwrap(),
        ChangeWait::Changed
    );
    for _ in 0..3 {
        assert_eq!(
            adapter.wait_for_changes(&cancel()).await.unwrap(),
            ChangeWait::Quiet
        );
    }
    assert!(h.commands("IDLE").await.len() >= 3);
    let connections = h.fakes.imap_stats(&h.imap).await.unwrap().connection_count;
    h.fakes.imap_drop_connections(&h.imap).await.unwrap();
    // After a reconnect the wait reports a change: changes may have been missed.
    let mut result = adapter.wait_for_changes(&cancel()).await.unwrap();
    if result == ChangeWait::Quiet {
        result = adapter.wait_for_changes(&cancel()).await.unwrap();
    }
    assert_eq!(result, ChangeWait::Changed);
    assert!(h.fakes.imap_stats(&h.imap).await.unwrap().connection_count > connections);
    // And the re-established connection keeps watching.
    h.deliver("INBOX", &SyntheticMessage::new("after reconnect"), &[])
        .await;
    let mut seen = false;
    for _ in 0..5 {
        if adapter.wait_for_changes(&cancel()).await.unwrap() == ChangeWait::Changed {
            seen = true;
            break;
        }
    }
    assert!(seen);
    h.finish().await;
}
