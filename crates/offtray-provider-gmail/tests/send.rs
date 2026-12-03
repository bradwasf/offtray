//! Identities, drafts and sending.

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
    CancellationToken, Envelope, ProviderAdapter, SaveDraftRequest, SendRequest, SendStatus,
    SentCopy,
};
use offtray_testkit_gmail::{FakeGmail, Fault, FaultAction, FaultMatch, Route, SendAsEntry};

use common::OWNER;

const BASE: i64 = 1_767_225_600_000;

fn message(id: &str, from: &str, to: &str, subject: &str, extra: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: <{id}@mailbox.example>\r\nDate: Thu, 15 Jan 2026 12:00:00 +0000\r\nFrom: {from}\r\nTo: {to}\r\n{extra}Subject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSynthetic text.\r\n"
    ))
}

fn request(id: &str, raw: Bytes, from: &str, to: &[&str]) -> SendRequest {
    SendRequest {
        raw,
        envelope: Envelope {
            from: from.to_owned(),
            to: to.iter().map(|s| (*s).to_owned()).collect(),
        },
        identity_key: from.to_ascii_lowercase(),
        draft_key: None,
        message_id: format!("<{id}@mailbox.example>"),
    }
}

fn sends(fake: &FakeGmail) -> usize {
    fake.requests()
        .iter()
        .filter(|r| r.route == Route::MessagesSend)
        .count()
}

async fn send(a: &dyn ProviderAdapter, r: SendRequest) -> offtray_contracts::provider::SendOutcome {
    a.send(r, &CancellationToken::new()).await.unwrap()
}

#[tokio::test]
async fn identities_come_from_send_as() {
    let fake = common::fake().await;
    fake.add_send_as(SendAsEntry {
        send_as_email: "Alias@Mailbox.example".to_owned(),
        display_name: "Alias".to_owned(),
        is_primary: false,
        is_default: false,
        verification_status: Some("accepted".to_owned()),
    });
    fake.add_send_as(SendAsEntry {
        send_as_email: "pending@elsewhere.example".to_owned(),
        display_name: String::new(),
        is_primary: false,
        is_default: false,
        verification_status: Some("pending".to_owned()),
    });
    let a = common::connected(&fake).await;
    let ids = a
        .adapter
        .list_identities(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids.iter().filter(|i| i.is_default).count(), 1);
    let primary = ids.iter().find(|i| i.address == OWNER).unwrap();
    assert!(primary.is_default && primary.provider_confirmed);
    let alias = ids
        .iter()
        .find(|i| i.key == "alias@mailbox.example")
        .unwrap();
    assert!(alias.provider_confirmed && !alias.is_default);
    let pending = ids
        .iter()
        .find(|i| i.key == "pending@elsewhere.example")
        .unwrap();
    assert!(!pending.provider_confirmed);
}

#[tokio::test]
async fn send_is_accepted_with_a_provider_sent_copy_and_bcc_delivered() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let raw = message(
        "s1",
        OWNER,
        "rowan@mailbox.example",
        "Hello",
        "Cc: kim@mailbox.example\r\n",
    );
    let r = request(
        "s1",
        raw,
        OWNER,
        &[
            "rowan@mailbox.example",
            "kim@mailbox.example",
            "hidden@mailbox.example",
        ],
    );
    let out = send(&*a.adapter, r).await;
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
            "kim@mailbox.example",
            "rowan@mailbox.example"
        ]
    );
    assert!(sent[0].requested_thread_id.is_none());
    // Exactly one Sent copy, made by Gmail.
    let copies = fake.find_by_message_id("<s1@mailbox.example>");
    assert_eq!(copies.len(), 1);
    assert!(fake.message(&copies[0]).unwrap().labels.contains("SENT"));
    assert_eq!(sends(&fake), 1);
}

#[tokio::test]
async fn refused_identities_and_messages_are_rejected_without_sending() {
    let fake = common::fake().await;
    fake.add_send_as(SendAsEntry {
        send_as_email: "pending@elsewhere.example".to_owned(),
        display_name: String::new(),
        is_primary: false,
        is_default: false,
        verification_status: Some("pending".to_owned()),
    });
    let a = common::connected(&fake).await;
    let to = "rowan@mailbox.example";
    let cases = vec![
        // Unconfirmed alias.
        request(
            "r1",
            message("r1", "pending@elsewhere.example", to, "x", ""),
            "pending@elsewhere.example",
            &[to],
        ),
        // Unknown identity.
        request(
            "r2",
            message("r2", "nobody@elsewhere.example", to, "x", ""),
            "nobody@elsewhere.example",
            &[to],
        ),
        // From header does not match the identity.
        request(
            "r3",
            message("r3", "other@mailbox.example", to, "x", ""),
            OWNER,
            &[to],
        ),
        // A header recipient missing from the envelope.
        request(
            "r4",
            message(
                "r4",
                OWNER,
                "rowan@mailbox.example, extra@mailbox.example",
                "x",
                "",
            ),
            OWNER,
            &[to],
        ),
        // No recipients.
        request("r5", message("r5", OWNER, to, "x", ""), OWNER, &[]),
        // Invalid envelope address (header injection attempt).
        request(
            "r6",
            message("r6", OWNER, to, "x", ""),
            OWNER,
            &[to, "x@mailbox.example\r\nBcc: y@mailbox.example"],
        ),
    ];
    for (i, r) in cases.into_iter().enumerate() {
        let out = send(&*a.adapter, r).await;
        assert_eq!(out.status, SendStatus::Rejected, "case {i}");
        assert!(out.error.is_some(), "case {i}");
        assert_eq!(out.sent_copy, SentCopy::None);
    }
    let many: Vec<String> = (0..501).map(|i| format!("r{i}@mailbox.example")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let out = send(
        &*a.adapter,
        request("r7", message("r7", OWNER, to, "x", ""), OWNER, &refs),
    )
    .await;
    assert_eq!(out.status, SendStatus::Rejected);
    assert_eq!(sends(&fake), 0);
    assert_eq!(fake.sent().len(), 0);
}

#[tokio::test]
async fn replies_carry_the_thread_id_only_when_gmail_rules_hold() {
    let fake = common::fake().await;
    let original = fake.deliver(
        message(
            "orig",
            "rowan@mailbox.example",
            OWNER,
            "Plans for Friday",
            "",
        ),
        &offtray_testkit_gmail::DeliverOptions::default(),
    );
    let thread = fake.message(&original).unwrap().thread_id;
    let a = common::connected(&fake).await;
    let to = "rowan@mailbox.example";
    let reply = message(
        "re1",
        OWNER,
        to,
        "Re: Plans for Friday",
        "In-Reply-To: <orig@mailbox.example>\r\nReferences: <orig@mailbox.example>\r\n",
    );
    assert_eq!(
        send(&*a.adapter, request("re1", reply, OWNER, &[to]))
            .await
            .status,
        SendStatus::Accepted
    );
    let other_subject = message(
        "re2",
        OWNER,
        to,
        "Something else",
        "In-Reply-To: <orig@mailbox.example>\r\n",
    );
    assert_eq!(
        send(&*a.adapter, request("re2", other_subject, OWNER, &[to]))
            .await
            .status,
        SendStatus::Accepted
    );
    let unknown_parent = message(
        "re3",
        OWNER,
        to,
        "Re: Plans for Friday",
        "In-Reply-To: <missing@mailbox.example>\r\n",
    );
    assert_eq!(
        send(&*a.adapter, request("re3", unknown_parent, OWNER, &[to]))
            .await
            .status,
        SendStatus::Accepted
    );
    let sent = fake.sent();
    assert_eq!(
        sent[0].requested_thread_id.as_deref(),
        Some(thread.as_str())
    );
    assert_eq!(sent[0].thread_id, thread);
    assert!(sent[1].requested_thread_id.is_none());
    assert!(sent[2].requested_thread_id.is_none());
    let q = fake
        .requests()
        .into_iter()
        .find(|r| r.route == Route::MessagesList)
        .and_then(|r| r.param("q"))
        .unwrap();
    assert_eq!(q, "rfc822msgid:orig@mailbox.example");
}

#[tokio::test]
async fn ambiguous_failures_are_unknown_and_never_retried() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let to = "rowan@mailbox.example";
    // The connection drops after Gmail took (and processed) the request.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesSend),
            FaultAction::DropAfterBody { process: true },
        )
        .once(),
    );
    let out = send(
        &*a.adapter,
        request("u1", message("u1", OWNER, to, "x", ""), OWNER, &[to]),
    )
    .await;
    assert_eq!(out.status, SendStatus::Unknown);
    assert_eq!(
        out.error.as_ref().map(|e| e.category),
        Some(ErrorCategory::Ambiguous)
    );
    assert_eq!(
        out.sent_copy,
        SentCopy::Provider,
        "the engine must not append a copy"
    );
    assert_eq!(sends(&fake), 1, "never retried");
    assert_eq!(fake.sent().len(), 1);
    // A 5xx after the body: unknown too, not retried.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesSend),
            FaultAction::server_error(500),
        )
        .once(),
    );
    let out = send(
        &*a.adapter,
        request("u2", message("u2", OWNER, to, "x", ""), OWNER, &[to]),
    )
    .await;
    assert_eq!(out.status, SendStatus::Unknown);
    assert_eq!(sends(&fake), 2);
    // A timeout after the body: unknown, not retried.
    let mut runtime = common::runtime(&fake);
    runtime.timeouts.send = std::time::Duration::from_millis(300);
    let slow = common::account_with(&fake, runtime, None);
    slow.adapter
        .connect(&CancellationToken::new())
        .await
        .unwrap();
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesSend),
            FaultAction::Delay(std::time::Duration::from_secs(2)),
        )
        .once(),
    );
    let out = send(
        &*slow.adapter,
        request("u3", message("u3", OWNER, to, "x", ""), OWNER, &[to]),
    )
    .await;
    assert_eq!(out.status, SendStatus::Unknown);
    assert_eq!(sends(&fake), 3);
}

#[tokio::test]
async fn definite_refusals_are_rejected_or_retryable_errors() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let to = "rowan@mailbox.example";
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesSend),
            FaultAction::GoogleError {
                status: 400,
                reason: "invalidArgument".to_owned(),
                message: "Invalid To header".to_owned(),
                retry_after: None,
            },
        )
        .once(),
    );
    let out = send(
        &*a.adapter,
        request("d1", message("d1", OWNER, to, "x", ""), OWNER, &[to]),
    )
    .await;
    assert_eq!(out.status, SendStatus::Rejected);
    assert_eq!(
        out.error.as_ref().map(|e| e.category),
        Some(ErrorCategory::Permanent)
    );
    // The provider's text is not passed through.
    assert!(!out.error.unwrap().message.contains("Invalid To header"));

    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesSend),
            FaultAction::too_many_requests(Some("1")),
        )
        .once(),
    );
    let e = a
        .adapter
        .send(
            request("d2", message("d2", OWNER, to, "x", ""), OWNER, &[to]),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    assert_eq!(e.retry_after, Some(std::time::Duration::from_secs(1)));
    assert_eq!(fake.sent().len(), 0);

    // An expired token: Gmail answers 401 before doing anything, so the send
    // is repeated once with a refreshed token.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    fake.expire_access_tokens();
    let out = send(
        &*a.adapter,
        request("d3", message("d3", OWNER, to, "x", ""), OWNER, &[to]),
    )
    .await;
    assert_eq!(out.status, SendStatus::Accepted);
    assert_eq!(fake.sent().len(), 1);
}

#[tokio::test]
async fn cancellation_before_submission_sends_nothing() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let gone = CancellationToken::new();
    gone.cancel();
    let to = "rowan@mailbox.example";
    let e = a
        .adapter
        .send(
            request("c1", message("c1", OWNER, to, "x", ""), OWNER, &[to]),
            &gone,
        )
        .await
        .unwrap_err();
    assert!(e.is_cancelled());
    assert_eq!(sends(&fake), 0);
}

#[tokio::test]
async fn drafts_are_created_replaced_and_deleted_by_draft_or_message_id() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let cancel = CancellationToken::new();
    let to = "rowan@mailbox.example";
    let v1 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("d1", OWNER, to, "Draft", ""),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    let m1 = fake.mailbox(|m| m.drafts[&v1.key].clone());
    assert!(fake.message(&m1).unwrap().labels.contains("DRAFT"));
    let v2 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("d2", OWNER, to, "Draft", ""),
                replace_key: Some(v1.key.clone()),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(v2.key, v1.key, "drafts.update keeps the draft id");
    assert!(fake.message(&m1).is_none(), "the old draft message is gone");
    // Replace by the draft's message id (drafts made elsewhere).
    let m2 = fake.mailbox(|m| m.drafts[&v2.key].clone());
    let v3 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("d3", OWNER, to, "Draft", ""),
                replace_key: Some(m2.clone()),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(v3.key, v1.key);
    // A replace key that no longer exists creates a new draft.
    let v4 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("d4", OWNER, to, "Draft", ""),
                replace_key: Some("r0000000000000000999".to_owned()),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_ne!(v4.key, v1.key);
    // Delete by message id, by draft id, and unknown keys are no-ops.
    let m3 = fake.mailbox(|m| m.drafts[&v3.key].clone());
    a.adapter.delete_draft(&m3, &cancel).await.unwrap();
    a.adapter.delete_draft(&v4.key, &cancel).await.unwrap();
    a.adapter.delete_draft(&v4.key, &cancel).await.unwrap();
    a.adapter
        .delete_draft("../../messages/x", &cancel)
        .await
        .unwrap();
    assert!(fake.mailbox(|m| m.drafts.is_empty()));
    common::assert_no_delete(&fake);
}

#[tokio::test]
async fn a_sent_draft_is_removed_after_acceptance() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let cancel = CancellationToken::new();
    let to = "rowan@mailbox.example";
    let raw = message("ds", OWNER, to, "Draft to send", "");
    let draft = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: raw.clone(),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    let mut r = request("ds", raw, OWNER, &[to]);
    r.draft_key = Some(draft.key.clone());
    assert_eq!(send(&*a.adapter, r).await.status, SendStatus::Accepted);
    assert!(fake.mailbox(|m| !m.drafts.contains_key(&draft.key)));
    let _ = BASE;
}

/// What ADR 0023's reconciliation relies on: drafts arrive through sync with
/// the `DRAFT` label and their Message-ID, an update replaces the draft's
/// message, and removing a superseded or non-draft key touches nothing else.
#[tokio::test]
async fn drafts_sync_with_their_message_id_and_stale_keys_remove_nothing_else() {
    use offtray_contracts::provider::SyncChange;
    let fake = common::fake().await;
    let inbox = common::deliver(&fake, "kept", &["INBOX"], BASE);
    let a = common::connected(&fake).await;
    let cancel = CancellationToken::new();
    let to = "rowan@mailbox.example";
    let first = common::pull_all(&*a.adapter, None, 50).await;
    let cursor = first.last().unwrap().cursor.clone();
    let v1 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("tok.1", OWNER, to, "Draft", ""),
                replace_key: None,
            },
            &cancel,
        )
        .await
        .unwrap();
    let m1 = fake.mailbox(|m| m.drafts[&v1.key].clone());
    let v2 = a
        .adapter
        .save_draft(
            SaveDraftRequest {
                raw: message("tok.2", OWNER, to, "Draft", ""),
                replace_key: Some(v1.key.clone()),
            },
            &cancel,
        )
        .await
        .unwrap();
    let m2 = fake.mailbox(|m| m.drafts[&v2.key].clone());
    assert_ne!(m1, m2);
    let changes: Vec<SyncChange> = common::pull_all(&*a.adapter, Some(cursor), 50)
        .await
        .into_iter()
        .flat_map(|b| b.changes)
        .collect();
    let upsert = changes
        .iter()
        .find_map(|c| match c {
            SyncChange::MessageUpsert { message } if message.key == m2 => Some(message),
            _ => None,
        })
        .expect("the current draft message is reported");
    assert!(upsert.flags.draft);
    assert!(upsert.mailbox_keys.iter().any(|k| k == "DRAFT"));
    assert_eq!(
        upsert.headers.message_id.as_deref(),
        Some("<tok.2@mailbox.example>")
    );
    assert!(
        changes.iter().all(|c| !matches!(
            c,
            SyncChange::MessageUpsert { message } if message.key == m1
        )),
        "the superseded draft message is not reported as present"
    );
    // A superseded message id and a non-draft message are no-ops.
    a.adapter.delete_draft(&m1, &cancel).await.unwrap();
    a.adapter.delete_draft(&inbox, &cancel).await.unwrap();
    assert!(fake.mailbox(|m| m.drafts.contains_key(&v2.key)));
    assert!(fake.message(&inbox).is_some());
    // Delete after send: the draft id is removed once; a repeat is a no-op.
    a.adapter.delete_draft(&v2.key, &cancel).await.unwrap();
    a.adapter.delete_draft(&v2.key, &cancel).await.unwrap();
    assert!(fake.mailbox(|m| m.drafts.is_empty()));
    assert!(fake.message(&inbox).is_some());
    common::assert_no_delete(&fake);
}
