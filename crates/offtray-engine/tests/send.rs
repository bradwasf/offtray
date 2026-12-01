//! Drafts and the send pipeline: revisions, prefill, cross-account sources,
//! Undo Send, exactly-once delivery, idempotency, scheduled and overdue
//! sends, rejection, ambiguous sends, crashes, Sent copies.
#![allow(
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::assert_is_empty,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]

mod common;

use std::time::Duration;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::api::{CreateDraftRequest, SendDraftRequest, UpdateDraftRequest, ViewId};
use offtray_contracts::domain::{
    Draft, DraftContentPatch, DraftKind, EmailAddress, MailboxRole, OutboxAction, OutboxStatus,
};
use offtray_contracts::ids::{AccountId, DraftId, Instant};
use offtray_engine::DraftAttachmentUpload;
use offtray_provider_mock::{FailureRule, MockMailServer, Operation, SentOutcome};

fn content(to: &[&str], subject: &str) -> DraftContentPatch {
    DraftContentPatch {
        to: Some(to.iter().map(|a| addr(a)).collect()),
        bcc: Some(vec![addr("hidden@example.net")]),
        subject: Some(subject.to_owned()),
        body_text: Some("Hello from the test.".to_owned()),
        body_html: Some(Some(
            "<p>Hello <b>from</b> the test.<script>bad()</script></p>".to_owned(),
        )),
        ..DraftContentPatch::default()
    }
}

async fn new_draft(h: &Harness, account: &AccountId, subject: &str) -> Draft {
    h.engine
        .create_draft(CreateDraftRequest {
            account_id: account.clone(),
            kind: DraftKind::New,
            in_reply_to_message_id: None,
            content: Some(content(&["friend@example.org"], subject)),
        })
        .await
        .unwrap()
}

async fn listed(h: &Harness, draft: &DraftId) -> bool {
    h.store
        .read(|rx| rx.drafts().list(None))
        .await
        .unwrap()
        .iter()
        .any(|d| &d.id == draft)
}

async fn exists(h: &Harness, draft: &DraftId) -> bool {
    let d = draft.clone();
    h.store
        .read(move |rx| rx.drafts().get(&d, None))
        .await
        .unwrap()
        .is_some()
}

fn send(draft: &Draft, key: &str, at: Option<Instant>) -> SendDraftRequest {
    SendDraftRequest {
        idempotency_key: op(key),
        expected_revision: draft.revision,
        send_at: at,
    }
}

async fn status(h: &Harness, id: &offtray_contracts::ids::OutboxId) -> OutboxStatus {
    let i = id.clone();
    h.store
        .read(move |rx| rx.outbox().get(&i, None))
        .await
        .unwrap()
        .unwrap()
        .item
        .status
}

fn sent_with(server: &MockMailServer, subject: &str) -> usize {
    server
        .sent_log()
        .iter()
        .filter(|r| String::from_utf8_lossy(&r.raw).contains(subject))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drafts_have_revisions_and_validated_content() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    let (other, other_server) = h.folders().await;
    h.synced(&id, &server).await;
    h.synced(&other, &other_server).await;
    let d = new_draft(&h, &id, "Plans").await;
    assert_eq!(d.revision, 1);
    let html = d.body_html.clone().unwrap();
    assert!(!html.contains("script") && html.contains("<b>"));
    let mut c = d.content();
    c.subject = "Plans, v2".to_owned();
    let d2 = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: 1,
                content: c.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(d2.revision, 2);
    // A stale revision is a conflict carrying the current draft.
    let e = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: 1,
                content: c.clone(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    assert_eq!(e.current_draft.unwrap().revision, 2);
    // Identities must belong to the account.
    let foreign = h.account(&other).await.identities[0].id.clone();
    let mut bad = d2.content();
    bad.identity_id = foreign;
    let e = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: 2,
                content: bad,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::ValidationFailed);
    // Header injection in a recipient is refused.
    let mut inj = d2.content();
    inj.to = vec![EmailAddress {
        name: Some("Evil\r\nBcc: x@example.org".to_owned()),
        address: "a@example.org".to_owned(),
    }];
    let e = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: 2,
                content: inj,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::ValidationFailed);
    // Attachments: sanitized names, caps.
    let with = h
        .engine
        .add_draft_attachment(
            &d.id,
            DraftAttachmentUpload {
                filename: "../../etc/report\u{202e}fdp.exe".to_owned(),
                mime_type: "application/pdf".to_owned(),
                content: bytes::Bytes::from_static(b"%PDF-1.4 synthetic"),
            },
        )
        .await
        .unwrap();
    let a = &with.attachments[0];
    assert!(!a.filename.contains('/') && !a.filename.contains('\u{202e}'));
    let too_big = vec![0u8; usize::try_from(h.options.max_attachment_bytes).unwrap() + 1];
    let e = h
        .engine
        .add_draft_attachment(
            &d.id,
            DraftAttachmentUpload {
                filename: "big.bin".to_owned(),
                mime_type: "application/octet-stream".to_owned(),
                content: too_big.into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::PayloadTooLarge);
    let without = h
        .engine
        .remove_draft_attachment(&d.id, &a.id)
        .await
        .unwrap();
    assert!(without.attachments.is_empty());
    h.engine.delete_draft(&d.id).await.unwrap();
    assert!(!exists(&h, &d.id).await);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replies_and_forwards_are_prefilled_from_the_same_account_only() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    let (other, other_server) = h.folders().await;
    h.synced(&id, &server).await;
    h.synced(&other, &other_server).await;
    let conv = h
        .conversations(ViewId::Inbox, Some(&id))
        .await
        .into_iter()
        .find(|c| c.has_attachments)
        .unwrap();
    let source = h
        .states(&conv.id)
        .await
        .into_iter()
        .rfind(|s| s.placement == offtray_storage::repos::Placement::Inbox)
        .unwrap();
    let raw = server.message(&source.provider_key).unwrap();
    let reply = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::Reply,
            in_reply_to_message_id: Some(source.id.clone()),
            content: None,
        })
        .await
        .unwrap();
    assert!(reply.subject.starts_with("Re:"));
    assert_eq!(reply.in_reply_to_message_id, Some(source.id.clone()));
    assert_eq!(reply.conversation_id, Some(conv.id.clone()));
    let sender = raw
        .headers
        .reply_to
        .first()
        .or(raw.headers.from.first())
        .unwrap()
        .address
        .clone();
    assert!(
        reply
            .to
            .iter()
            .any(|a| a.address.eq_ignore_ascii_case(&sender))
    );
    assert!(!reply.body_text.is_empty());
    let r = reply.id.clone();
    let threading = h
        .store
        .read(move |rx| rx.drafts().threading(&r, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(threading.in_reply_to_rfc_id, raw.headers.message_id);
    let forward = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::Forward,
            in_reply_to_message_id: Some(source.id.clone()),
            content: None,
        })
        .await
        .unwrap();
    assert!(forward.subject.starts_with("Fwd:"));
    assert!(forward.to.is_empty());
    assert!(
        !forward.attachments.is_empty(),
        "forward carries the attachments"
    );
    // A message of another account is never a source.
    let foreign = h.conversations(ViewId::Inbox, Some(&other)).await[0]
        .id
        .clone();
    let foreign_msg = h.states(&foreign).await[0].id.clone();
    let e = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::Reply,
            in_reply_to_message_id: Some(foreign_msg),
            content: None,
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_window_cancel_restores_the_draft() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Cancel me").await;
    let item = h
        .engine
        .send_draft(&d.id, send(&d, "send-cancel", None))
        .await
        .unwrap();
    assert_eq!(item.status, OutboxStatus::UndoWindow);
    assert_eq!(
        item.send_at,
        T0.checked_add(Duration::from_secs(10)).unwrap()
    );
    assert!(
        !listed(&h, &d.id).await,
        "a queued draft leaves the draft list"
    );
    let e = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: 1,
                content: d.content(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    let cancelled = h.engine.cancel_outbox_item(&item.id).await.unwrap();
    assert_eq!(cancelled.status, OutboxStatus::Cancelled);
    assert!(listed(&h, &d.id).await, "the draft is back");
    h.advance(Duration::from_secs(60), Duration::from_secs(5))
        .await;
    assert!(server.sent_log().is_empty());
    h.engine.stop().await;
}

async fn exactly_once(model: offtray_contracts::capabilities::MailboxModel) {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = match model {
        offtray_contracts::capabilities::MailboxModel::Labels => h.labels().await,
        offtray_contracts::capabilities::MailboxModel::Folders => h.folders().await,
    };
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Exactly once").await;
    let req = send(&d, "send-once", None);
    let item = h.engine.send_draft(&d.id, req.clone()).await.unwrap();
    // Replay before and after the send: same item, no second job.
    assert_eq!(
        h.engine.send_draft(&d.id, req.clone()).await.unwrap().id,
        item.id
    );
    h.advance(Duration::from_secs(9), Duration::from_secs(3))
        .await;
    assert!(server.sent_log().is_empty(), "sent inside the undo window");
    h.advance(Duration::from_secs(2), Duration::from_secs(1))
        .await;
    eventually("sent", || async {
        status(&h, &item.id).await == OutboxStatus::Sent
    })
    .await;
    let log = server.sent_log();
    assert_eq!(log.len(), 1);
    let rec = &log[0];
    assert!(
        rec.envelope_to.iter().any(|a| a == "hidden@example.net"),
        "Bcc in the envelope"
    );
    assert!(!rec.raw_had_bcc_header, "Bcc header leaked");
    assert_eq!(rec.outcome, SentOutcome::Accepted);
    assert!(!exists(&h, &d.id).await, "the sent draft is deleted");
    assert_eq!(h.engine.send_draft(&d.id, req).await.unwrap().id, item.id);
    // Exactly one Sent copy at the provider and locally.
    h.synced(&id, &server).await;
    let copies = server.find_keys_by_message_id(&rec.message_id);
    assert_eq!(copies.len(), 1, "duplicate Sent copy at the provider");
    let sent_key = server.role_key(MailboxRole::Sent).unwrap();
    assert!(
        server
            .message(&copies[0])
            .unwrap()
            .mailbox_keys
            .contains(&sent_key)
    );
    let (a, rfc) = (id.clone(), rec.message_id.clone());
    let local = h
        .store
        .read(move |rx| rx.messages().by_rfc_message_id(&a, &rfc))
        .await
        .unwrap();
    assert_eq!(local.len(), 1);
    h.advance(Duration::from_hours(2), Duration::from_mins(10))
        .await;
    assert_eq!(server.sent_log().len(), 1);
    assert_eq!(server.failures().calls(Operation::Send), 1);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delivery_happens_exactly_once_after_the_window_labels() {
    exactly_once(offtray_contracts::capabilities::MailboxModel::Labels).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delivery_happens_exactly_once_after_the_window_folders() {
    exactly_once(offtray_contracts::capabilities::MailboxModel::Folders).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_send_goes_out_at_its_time() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Later").await;
    let at = T0.checked_add(Duration::from_hours(1)).unwrap();
    let item = h
        .engine
        .send_draft(&d.id, send(&d, "send-later", Some(at)))
        .await
        .unwrap();
    assert_eq!(item.status, OutboxStatus::Scheduled);
    assert_eq!(h.engine.list_outbox().await.unwrap().len(), 1);
    eventually("one timer at the send time", || async {
        h.clock.next_deadline() == Some(at) && h.clock.pending_timers() == 1
    })
    .await;
    h.advance(Duration::from_mins(59), Duration::from_mins(5))
        .await;
    assert!(server.sent_log().is_empty());
    h.advance(Duration::from_mins(2), Duration::from_mins(1))
        .await;
    eventually("sent", || async {
        status(&h, &item.id).await == OutboxStatus::Sent
    })
    .await;
    assert_eq!(sent_with(&server, "Later"), 1);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overdue_scheduled_sends_follow_the_grace_policy() {
    let mut h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let late = new_draft(&h, &id, "Too late").await;
    let ok = new_draft(&h, &id, "Slightly late").await;
    let a = h
        .engine
        .send_draft(
            &late.id,
            send(
                &late,
                "late",
                Some(T0.checked_add(Duration::from_hours(1)).unwrap()),
            ),
        )
        .await
        .unwrap();
    let b = h
        .engine
        .send_draft(
            &ok.id,
            send(
                &ok,
                "ok",
                Some(T0.checked_add(Duration::from_mins(170)).unwrap()),
            ),
        )
        .await
        .unwrap();
    h.engine.stop().await;
    // Down for three hours: a is 2 h late (held), b 10 min late (sent).
    h.clock.advance(Duration::from_hours(3));
    h.restart().await;
    h.start().await;
    eventually("decided", || async {
        status(&h, &a.id).await == OutboxStatus::Failed
            && status(&h, &b.id).await == OutboxStatus::Sent
    })
    .await;
    assert_eq!(sent_with(&server, "Too late"), 0);
    assert_eq!(sent_with(&server, "Slightly late"), 1);
    // Held for the owner: visible in the outbox with its two decisions, the
    // draft still attached (hidden), nothing sent.
    assert!(
        !listed(&h, &late.id).await,
        "the held draft waits in the outbox"
    );
    let held = h
        .engine
        .list_outbox()
        .await
        .unwrap()
        .into_iter()
        .find(|i| i.id == a.id)
        .unwrap();
    assert!(held.error_message.is_some());
    assert_eq!(
        held.actions,
        [OutboxAction::SendNow, OutboxAction::RestoreDraft]
    );
    // A decision it does not offer is refused.
    let e = h
        .engine
        .resolve_outbox_item(&a.id, OutboxAction::MarkSent)
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    // "Send now" sends it, once.
    let again = h
        .engine
        .resolve_outbox_item(&a.id, OutboxAction::SendNow)
        .await
        .unwrap();
    assert_eq!(again.status, OutboxStatus::Scheduled);
    h.advance(Duration::from_secs(2), Duration::from_secs(1))
        .await;
    eventually("sent now", || async {
        status(&h, &a.id).await == OutboxStatus::Sent
    })
    .await;
    assert_eq!(sent_with(&server, "Too late"), 1);
    // Its raw message is released once sent.
    let i = a.id.clone();
    let job = h
        .store
        .read(move |rx| rx.outbox().get(&i, None))
        .await
        .unwrap()
        .unwrap();
    assert!(job.raw_blob_id.is_none(), "raw message released");
    h.engine.stop().await;
}

/// The owner resolves a send whose outcome is uncertain: never retried
/// automatically, visible as "delivery uncertain" with two decisions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_resolves_an_uncertain_send() {
    for action in [OutboxAction::MarkSent, OutboxAction::RestoreDraft] {
        let h = Harness::new().await;
        h.start().await;
        let (id, server) = h.folders().await;
        h.synced(&id, &server).await;
        server.failures().ambiguous_next_send(1);
        let d = new_draft(&h, &id, "Maybe sent").await;
        let item = h
            .engine
            .send_draft(&d.id, send(&d, "send-uncertain", None))
            .await
            .unwrap();
        h.advance(Duration::from_secs(11), Duration::from_secs(1))
            .await;
        eventually("unknown", || async {
            status(&h, &item.id).await == OutboxStatus::Unknown
        })
        .await;
        let listed_item = h
            .engine
            .list_outbox()
            .await
            .unwrap()
            .into_iter()
            .find(|i| i.id == item.id)
            .unwrap();
        assert_eq!(
            listed_item.actions,
            [OutboxAction::MarkSent, OutboxAction::RestoreDraft]
        );
        assert!(!listed(&h, &d.id).await, "hidden while uncertain");
        let done = h
            .engine
            .resolve_outbox_item(&item.id, action)
            .await
            .unwrap();
        assert!(done.actions.is_empty());
        if action == OutboxAction::MarkSent {
            assert_eq!(done.status, OutboxStatus::Sent);
            assert!(!listed(&h, &d.id).await, "the draft is discarded");
        } else {
            assert_eq!(done.status, OutboxStatus::Cancelled);
            assert!(listed(&h, &d.id).await, "the draft is back in Drafts");
        }
        let i = item.id.clone();
        let job = h
            .store
            .read(move |rx| rx.outbox().get(&i, None))
            .await
            .unwrap()
            .unwrap();
        assert!(job.raw_blob_id.is_none(), "raw message released");
        // Idempotent in effect: a second decision is refused, nothing else happens.
        assert_eq!(
            h.engine
                .resolve_outbox_item(&item.id, action)
                .await
                .unwrap_err()
                .code,
            ApiErrorCode::Conflict
        );
        assert_eq!(server.sent_log().len(), 1, "never re-sent");
        h.engine.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_send_fails_and_restores_the_draft() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let unconfirmed = h
        .account(&id)
        .await
        .identities
        .into_iter()
        .find(|i| !i.provider_confirmed)
        .unwrap();
    let mut d = new_draft(&h, &id, "From the wrong address").await;
    let mut c = d.content();
    c.identity_id = unconfirmed.id;
    d = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: d.revision,
                content: c,
            },
        )
        .await
        .unwrap();
    let item = h
        .engine
        .send_draft(&d.id, send(&d, "send-rejected", None))
        .await
        .unwrap();
    h.advance(Duration::from_secs(11), Duration::from_secs(1))
        .await;
    eventually("failed", || async {
        status(&h, &item.id).await == OutboxStatus::Failed
    })
    .await;
    assert!(server.sent_log().is_empty());
    assert!(listed(&h, &d.id).await);
    let i = item.id.clone();
    let job = h
        .store
        .read(move |rx| rx.outbox().get(&i, None))
        .await
        .unwrap()
        .unwrap();
    assert!(job.item.error_category.is_some() && job.item.error_message.is_some());
    // A provider failure before submission is retried, then fails for good.
    let d2 = new_draft(&h, &id, "Provider down").await;
    server.failures().inject(
        FailureRule::new(
            Operation::Send,
            offtray_contracts::errors::ErrorCategory::Transient,
        )
        .times(2),
    );
    let item2 = h
        .engine
        .send_draft(&d2.id, send(&d2, "send-retry", None))
        .await
        .unwrap();
    h.advance(Duration::from_mins(5), Duration::from_secs(1))
        .await;
    eventually("sent after retries", || async {
        status(&h, &item2.id).await == OutboxStatus::Sent
    })
    .await;
    assert_eq!(sent_with(&server, "Provider down"), 1);
    h.engine.stop().await;
}

async fn ambiguous(
    model: offtray_contracts::capabilities::MailboxModel,
) -> (Harness, OutboxStatus) {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = match model {
        offtray_contracts::capabilities::MailboxModel::Labels => h.labels().await,
        offtray_contracts::capabilities::MailboxModel::Folders => h.folders().await,
    };
    h.synced(&id, &server).await;
    server.failures().ambiguous_next_send(1);
    let d = new_draft(&h, &id, "Maybe sent").await;
    let item = h
        .engine
        .send_draft(&d.id, send(&d, "send-ambiguous", None))
        .await
        .unwrap();
    h.advance(Duration::from_secs(11), Duration::from_secs(1))
        .await;
    eventually("not pending", || async {
        !matches!(
            status(&h, &item.id).await,
            OutboxStatus::UndoWindow | OutboxStatus::Sending
        )
    })
    .await;
    h.synced(&id, &server).await;
    settle().await;
    // Never retried automatically, whatever happens later.
    h.advance(Duration::from_hours(12), Duration::from_mins(30))
        .await;
    assert_eq!(server.failures().calls(Operation::Send), 1);
    assert_eq!(server.sent_log().len(), 1);
    let s = status(&h, &item.id).await;
    (h, s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_send_is_unknown_and_never_retried_folders() {
    // The folders adapter appended no Sent copy: it stays unknown.
    let (h, s) = ambiguous(offtray_contracts::capabilities::MailboxModel::Folders).await;
    assert_eq!(s, OutboxStatus::Unknown);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_send_reconciles_to_sent_when_the_sent_copy_appears() {
    // The labels provider kept its Sent copy: sync proves it went out.
    let (h, s) = ambiguous(offtray_contracts::capabilities::MailboxModel::Labels).await;
    assert_eq!(s, OutboxStatus::Sent);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_while_sending_leaves_the_job_unknown() {
    let mut h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Interrupted").await;
    let item = h
        .engine
        .send_draft(&d.id, send(&d, "send-crash", None))
        .await
        .unwrap();
    h.engine.stop().await;
    // Another process claimed the job (durably `sending`) and died.
    h.clock.advance(Duration::from_secs(11));
    let claimed = h
        .store
        .transaction(|tx| tx.outbox().claim_due())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.item.id, item.id);
    h.restart().await;
    h.start().await;
    eventually("unknown", || async {
        status(&h, &item.id).await == OutboxStatus::Unknown
    })
    .await;
    h.advance(Duration::from_hours(1), Duration::from_mins(5))
        .await;
    assert!(
        server.sent_log().is_empty(),
        "an interrupted send was retried"
    );
    assert_eq!(status(&h, &item.id).await, OutboxStatus::Unknown);
    h.engine.stop().await;
}
