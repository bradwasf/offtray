//! The identity, drafts and sending.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use bytes::Bytes;
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, Envelope, ProviderAdapter, SaveDraftRequest, SendOutcome, SendRequest,
    SendStatus, SentCopy,
};
use offtray_testkit_graph::{FakeGraph, Fault, FaultAction, FaultMatch, Route};

use common::OWNER;

fn message(id: &str, from: &str, to: &str, extra: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: <{id}@mailbox.example>\r\nDate: Thu, 15 Jan 2026 12:00:00 +0000\r\nFrom: {from}\r\nTo: {to}\r\n{extra}Subject: Synthetic {id}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSynthetic text.\r\n"
    ))
}

fn request(id: &str, raw: Bytes, to: &[&str]) -> SendRequest {
    SendRequest {
        raw,
        envelope: Envelope {
            from: OWNER.to_owned(),
            to: to.iter().map(|s| (*s).to_owned()).collect(),
        },
        identity_key: OWNER.to_owned(),
        draft_key: None,
        message_id: format!("<{id}@mailbox.example>"),
    }
}

fn sends(fake: &FakeGraph) -> usize {
    fake.requests()
        .iter()
        .filter(|r| r.route == Route::SendMail)
        .count()
}

async fn send(a: &dyn ProviderAdapter, r: SendRequest) -> SendOutcome {
    a.send(r, &CancellationToken::new()).await.unwrap()
}

#[tokio::test]
async fn the_mailbox_address_is_the_only_identity() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let ids = a
        .adapter
        .list_identities(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].key, OWNER);
    assert!(ids[0].is_default && ids[0].provider_confirmed);
}

#[tokio::test]
async fn send_submits_mime_with_hidden_recipients_and_graph_keeps_the_copy() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let raw = message(
        "s1",
        OWNER,
        "rowan@mailbox.example",
        "Cc: kai@mailbox.example\r\n",
    );
    let out = send(
        &*a.adapter,
        request(
            "s1",
            raw,
            &[
                "rowan@mailbox.example",
                "kai@mailbox.example",
                "hidden@mailbox.example",
            ],
        ),
    )
    .await;
    assert_eq!(out.status, SendStatus::Accepted);
    assert_eq!(out.sent_copy, SentCopy::Provider);
    let sent = fake.sent();
    assert_eq!(sent.len(), 1);
    let mut to = sent[0].to.clone();
    to.sort();
    assert_eq!(
        to,
        vec![
            "hidden@mailbox.example",
            "kai@mailbox.example",
            "rowan@mailbox.example"
        ]
    );
    assert_eq!(sent[0].message_id.as_deref(), Some("<s1@mailbox.example>"));
    let r = fake
        .requests()
        .into_iter()
        .find(|r| r.route == Route::SendMail)
        .unwrap();
    assert_eq!(r.content_type.as_deref(), Some("text/plain"));
    // Graph saved the Sent Items copy; the adapter did not upload one.
    let copies = fake.find_by_message_id("<s1@mailbox.example>");
    assert_eq!(copies.len(), 1);
    assert_eq!(
        fake.message(&copies[0]).unwrap().folder,
        fake.well_known_id("sentitems").unwrap()
    );
}

#[tokio::test]
async fn sending_removes_the_draft_it_came_from() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let raw = message("d1", OWNER, "rowan@mailbox.example", "");
    let draft = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: raw.clone(),
                replace_key: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut r = request("d1", raw, &["rowan@mailbox.example"]);
    r.draft_key = Some(draft.key.clone());
    assert_eq!(send(&*a.adapter, r).await.status, SendStatus::Accepted);
    let deletes = fake.deletes();
    assert_eq!(deletes.len(), 1);
    assert!(deletes[0].was_draft);
    common::assert_never_deletes_mail(&fake);
}

#[tokio::test]
async fn requests_that_cannot_be_sent_are_rejected_without_a_request() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let to = ["rowan@mailbox.example"];
    let mut other_identity = request("x1", message("x1", OWNER, to[0], ""), &to);
    other_identity.identity_key = "alias@mailbox.example".to_owned();
    let mut other_envelope = request("x2", message("x2", OWNER, to[0], ""), &to);
    other_envelope.envelope.from = "alias@mailbox.example".to_owned();
    let cases = [
        other_identity,
        other_envelope,
        request("x3", message("x3", "alias@mailbox.example", to[0], ""), &to),
        request("x4", message("x4", OWNER, to[0], ""), &[]),
        request("x5", message("x5", OWNER, "zed@mailbox.example", ""), &to),
        request("x6", message("x6", OWNER, to[0], ""), &["not an address"]),
        request("x7", Bytes::new(), &to),
        request("x8", Bytes::from(vec![b'a'; 3_000_001]), &to),
    ];
    for (i, r) in cases.into_iter().enumerate() {
        let out = send(&*a.adapter, r).await;
        assert_eq!(out.status, SendStatus::Rejected, "case {i}");
        assert_eq!(out.sent_copy, SentCopy::None);
        assert_eq!(
            out.error.as_ref().map(|e| e.category),
            Some(ErrorCategory::Permanent),
            "case {i}"
        );
    }
    assert_eq!(sends(&fake), 0);
}

#[tokio::test]
async fn a_lost_response_is_unknown_and_never_retried() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::SendMail),
            FaultAction::DropAfterBody { process: true },
        )
        .once(),
    );
    let out = send(
        &*a.adapter,
        request(
            "u1",
            message("u1", OWNER, "rowan@mailbox.example", ""),
            &["rowan@mailbox.example"],
        ),
    )
    .await;
    assert_eq!(out.status, SendStatus::Unknown);
    assert_eq!(
        out.error.as_ref().map(|e| e.category),
        Some(ErrorCategory::Ambiguous)
    );
    assert_eq!(sends(&fake), 1, "an ambiguous send is never repeated");
    assert_eq!(fake.sent().len(), 1, "the fake did send it");
}

#[tokio::test]
async fn server_errors_after_submission_are_unknown() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::SendMail),
            FaultAction::server_error(500),
        )
        .once(),
    );
    let out = send(
        &*a.adapter,
        request(
            "u2",
            message("u2", OWNER, "rowan@mailbox.example", ""),
            &["rowan@mailbox.example"],
        ),
    )
    .await;
    assert_eq!(out.status, SendStatus::Unknown);
    assert_eq!(sends(&fake), 1);
}

#[tokio::test]
async fn definite_refusals_are_rejected_or_retryable() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let r = || {
        request(
            "r1",
            message("r1", OWNER, "rowan@mailbox.example", ""),
            &["rowan@mailbox.example"],
        )
    };
    // Throttled: nothing was sent; the engine retries.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::SendMail),
            FaultAction::throttled(Some("0")),
        )
        .once(),
    );
    let e = a
        .adapter
        .send(r(), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    // Too large for Graph.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::SendMail),
            FaultAction::GraphError {
                status: 413,
                code: "ErrorRequestEntityTooLarge".to_owned(),
                message: "The request is too large.".to_owned(),
                retry_after: None,
            },
        )
        .once(),
    );
    let out = send(&*a.adapter, r()).await;
    assert_eq!(out.status, SendStatus::Rejected);
    assert_eq!(
        out.error.as_ref().map(|e| e.category),
        Some(ErrorCategory::Permanent)
    );
    // Send-as refused by Exchange.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::SendMail),
            FaultAction::GraphError {
                status: 403,
                code: "ErrorSendAsDenied".to_owned(),
                message: "x".to_owned(),
                retry_after: None,
            },
        )
        .once(),
    );
    assert_eq!(send(&*a.adapter, r()).await.status, SendStatus::Rejected);
    assert_eq!(fake.sent().len(), 0);
}

#[tokio::test]
async fn drafts_are_created_replaced_and_deleted_only_when_drafts() {
    let fake = common::fake().await;
    let inbox_id = common::deliver(&fake, "in1", "inbox", 1_768_478_400_000);
    let a = common::connected(&fake).await;
    let cancel = CancellationToken::new();
    let drafts = fake.well_known_id("drafts").unwrap();
    let v1 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("dv1", OWNER, "rowan@mailbox.example", ""),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    assert!(v1.key.starts_with(&format!("{drafts}~")));
    let r = fake
        .requests()
        .into_iter()
        .find(|r| r.route == Route::MessageCreate)
        .unwrap();
    assert_eq!(r.content_type.as_deref(), Some("text/plain"));
    let v2 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("dv2", OWNER, "rowan@mailbox.example", ""),
                replace_key: Some(v1.key.clone()),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_ne!(v1.key, v2.key);
    assert_eq!(fake.find_by_message_id("<dv1@mailbox.example>").len(), 0);
    assert_eq!(fake.find_by_message_id("<dv2@mailbox.example>").len(), 1);
    a.adapter.delete_draft(&v2.key, &cancel).await.unwrap();
    assert_eq!(fake.find_by_message_id("<dv2@mailbox.example>").len(), 0);
    // Unknown or malformed keys are a no-op.
    a.adapter.delete_draft(&v2.key, &cancel).await.unwrap();
    a.adapter.delete_draft("garbage", &cancel).await.unwrap();
    // A key that names a received message is never deleted.
    let inbox_key = format!("{}~{inbox_id}", fake.well_known_id("inbox").unwrap());
    let e = a
        .adapter
        .delete_draft(&inbox_key, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);
    assert!(fake.message(&inbox_id).is_some());
    // Replacing "a draft" whose key is a received message keeps it too.
    a.adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("dv3", OWNER, "rowan@mailbox.example", ""),
                replace_key: Some(inbox_key),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert!(fake.message(&inbox_id).is_some());
    common::assert_never_deletes_mail(&fake);
    // Too large for a MIME request.
    let e = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: Bytes::from(vec![b'a'; 3_000_001]),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);
}

/// Review G-01: a draft sent (or edited) by another client between the
/// "is it a draft?" check and the `DELETE` is not removed: the delete
/// carries the checked etag and Graph refuses it.
#[tokio::test]
async fn a_draft_that_changes_before_the_delete_is_kept() {
    let fake = std::sync::Arc::new(common::fake().await);
    let a = common::connected(&fake).await;
    let cancel = CancellationToken::new();
    let saved = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("race1", OWNER, "rowan@mailbox.example", ""),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    let id = saved.key.split('~').nth(1).unwrap().to_owned();
    let hold = fake.inject(Fault::new(
        FaultMatch::route(Route::MessageDelete),
        FaultAction::Stall,
    ));
    let adapter = std::sync::Arc::clone(&a.adapter);
    let key = saved.key.clone();
    let task =
        tokio::spawn(async move { adapter.delete_draft(&key, &CancellationToken::new()).await });
    // Wait until the DELETE has reached the fake, then "send" the draft from
    // another client: it moves to Sent Items with the same immutable id.
    for _ in 0..500 {
        if fake
            .requests()
            .iter()
            .any(|r| r.route == Route::MessageDelete)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let sent = fake.well_known_id("sentitems").unwrap();
    assert!(fake.move_message(&id, &sent));
    fake.mailbox(|m| {
        if let Some(msg) = m.messages.get_mut(&id) {
            msg.is_draft = false;
        }
    });
    fake.remove_fault(hold);
    let e = task.await.unwrap().unwrap_err();
    assert_eq!(e.category, ErrorCategory::Conflict);
    assert!(fake.message(&id).is_some(), "the sent message must survive");
    assert_eq!(fake.deletes().len(), 0);
}

/// Review G-01, follow-up: a draft whose etag is missing cannot be deleted
/// conditionally, so it is kept instead of deleted without a precondition.
#[tokio::test]
async fn a_draft_without_an_etag_is_kept() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let cancel = CancellationToken::new();
    let saved = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("noetag1", OWNER, "rowan@mailbox.example", ""),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    let id = saved.key.split('~').nth(1).unwrap().to_owned();
    fake.inject(Fault::new(
        FaultMatch::route(Route::MessageGet),
        FaultAction::Json {
            status: 200,
            body: serde_json::json!({ "id": id, "isDraft": true }),
            retry_after: None,
        },
    ));
    let e = a
        .adapter
        .delete_draft(&saved.key, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Conflict);
    assert!(fake.message(&id).is_some(), "the draft must be kept");
    assert_eq!(fake.deletes().len(), 0);
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| r.route == Route::MessageDelete),
        "no DELETE may be sent"
    );
}

/// Review follow-up: an etag that is not a single entity tag (`*`, a list,
/// an unquoted value) would make the `If-Match` delete unconditional or
/// match another version, so the draft is kept as if it had no etag.
#[tokio::test]
async fn a_draft_whose_etag_is_not_one_entity_tag_is_kept() {
    for (n, etag) in ["*", "\"a\", *", "\"a\", \"b\"", "CQAAABYAAAA"]
        .into_iter()
        .enumerate()
    {
        let fake = common::fake().await;
        let a = common::connected(&fake).await;
        let cancel = CancellationToken::new();
        let saved = a
            .adapter
            .save_draft(
                SaveDraftRequest {
                    raw: message(&format!("badetag{n}"), OWNER, "rowan@mailbox.example", ""),
                    replace_key: None,
                },
                &cancel,
            )
            .await
            .unwrap();
        let id = saved.key.split('~').nth(1).unwrap().to_owned();
        fake.inject(Fault::new(
            FaultMatch::route(Route::MessageGet),
            FaultAction::Json {
                status: 200,
                body: serde_json::json!({ "id": id, "isDraft": true, "@odata.etag": etag }),
                retry_after: None,
            },
        ));
        let e = a
            .adapter
            .delete_draft(&saved.key, &cancel)
            .await
            .unwrap_err();
        assert_eq!(e.category, ErrorCategory::Conflict, "{etag}");
        assert!(
            fake.message(&id).is_some(),
            "{etag}: the draft must be kept"
        );
        assert!(
            !fake
                .requests()
                .iter()
                .any(|r| r.route == Route::MessageDelete),
            "{etag}: no DELETE may be sent"
        );
    }
}
