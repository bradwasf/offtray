//! The control API, provider semantics, failure injection, chaos, push and
//! the live demo.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use common::{cancel, category, connected, demo_server, fresh, incremental, initial, now};
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{EmailAddress, MailboxRole};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{
    ChangeWait, Envelope, MutableFlag, MutationItemStatus, ProviderAdapter, ProviderMessage,
    ProviderMessageFlags, ProviderMutation, SaveDraftRequest, SendRequest, SendStatus, SentCopy,
    SyncChange, SyncRequest,
};
use offtray_provider_mock::{
    AdapterOptions, Chaos, DatasetSpec, DeliverOptions, FailureRule, Flag, LiveDemoOptions,
    MockMailServer, MockProvider, MockTime, Operation, PartialFailure, Persona, SentOutcome,
};
use offtray_testkit::conformance::Mirror;
use offtray_testkit::mail::{Compose, compose};

const MODELS: [MailboxModel; 2] = [MailboxModel::Labels, MailboxModel::Folders];

fn truth(server: &MockMailServer) -> BTreeMap<String, ProviderMessage> {
    server
        .all_messages()
        .into_iter()
        .map(|m| (m.key.clone(), m))
        .collect()
}

fn kind(c: &SyncChange) -> &'static str {
    match c {
        SyncChange::MailboxUpsert { .. } => "mailbox_upsert",
        SyncChange::MailboxRemove { .. } => "mailbox_remove",
        SyncChange::MessageUpsert { .. } => "message_upsert",
        SyncChange::MessageFlags { .. } => "message_flags",
        SyncChange::MessageMailboxes { .. } => "message_mailboxes",
        SyncChange::MessageRemove { .. } => "message_remove",
        SyncChange::MailboxReset { .. } => "mailbox_reset",
    }
}

fn inbox_keys(server: &MockMailServer) -> Vec<String> {
    let inbox = server.role_key(MailboxRole::Inbox).unwrap();
    server
        .all_messages()
        .into_iter()
        .filter(|m| m.mailbox_keys.contains(&inbox))
        .map(|m| m.key)
        .collect()
}

#[tokio::test]
async fn every_sync_change_kind_is_reported_and_the_mirror_converges() {
    let mut kinds = BTreeSet::new();
    for model in MODELS {
        let server = demo_server(Persona::Personal, model);
        let p = connected(&server).await;
        let mut mirror = Mirror::new();
        initial(&p, &mut mirror, 13).await;
        let key = server
            .deliver(fresh("kinds"), &DeliverOptions::default())
            .unwrap();
        server.set_flags_externally(
            std::slice::from_ref(&key),
            &[Flag::Flagged, Flag::Answered],
            &[],
        );
        let target = server.mailbox_key_by_name("Travel").unwrap();
        let moved = server
            .mutate_externally(&ProviderMutation::AddMailbox {
                keys: vec![key.clone()],
                mailbox_key: target.clone(),
            })
            .unwrap();
        assert_eq!(moved.items[0].status, MutationItemStatus::Applied);
        let victims = inbox_keys(&server);
        assert_eq!(server.expunge(&victims[..2]), 2);
        let created = server.create_mailbox("Ideas", None).unwrap();
        server.rename_mailbox(&created, "Better ideas").unwrap();
        server.delete_mailbox(&target).unwrap();
        if model == MailboxModel::Folders {
            server
                .reset_mailbox(&server.role_key(MailboxRole::Inbox).unwrap())
                .unwrap();
        }
        let run = incremental(&p, &mut mirror).await;
        kinds.extend(run.changes().map(kind));
        assert_eq!(
            mirror.messages,
            truth(&server),
            "{model:?}: mirror diverged"
        );
        assert_eq!(
            mirror.mailboxes.values().cloned().collect::<Vec<_>>().len(),
            server.list_mailboxes().len()
        );
        assert_eq!(mirror.mailboxes.get(&created).unwrap().name, "Better ideas");
    }
    assert_eq!(kinds.len(), 7, "kinds seen: {kinds:?}");
}

#[tokio::test]
async fn random_operations_keep_the_mirror_exact() {
    for model in MODELS {
        let server = demo_server(Persona::Work, model);
        let p = connected(&server).await;
        let mut mirror = Mirror::new();
        initial(&p, &mut mirror, 3).await;
        let mut seed = 0x5eed_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            seed >> 33
        };
        let user = server.mailbox_key_by_name("Hiring").unwrap();
        for step in 0..300u64 {
            let all = server.all_messages();
            let key = all[usize::try_from(next()).unwrap() % all.len()]
                .key
                .clone();
            let m = match next() % 9 {
                0 => ProviderMutation::Archive { keys: vec![key] },
                1 => ProviderMutation::Trash { keys: vec![key] },
                2 => ProviderMutation::RestoreToInbox { keys: vec![key] },
                3 => ProviderMutation::Spam { keys: vec![key] },
                4 => ProviderMutation::Move {
                    keys: vec![key],
                    to_mailbox_key: user.clone(),
                },
                5 => ProviderMutation::SetFlags {
                    keys: vec![key],
                    add: vec![MutableFlag::Seen],
                    remove: vec![MutableFlag::Flagged],
                },
                6 => ProviderMutation::AddMailbox {
                    keys: vec![key],
                    mailbox_key: user.clone(),
                },
                7 => {
                    server.expunge(&[key]);
                    continue;
                }
                _ => {
                    server
                        .deliver(
                            fresh(&format!("rnd-{model:?}-{step}")),
                            &DeliverOptions::default(),
                        )
                        .unwrap();
                    continue;
                }
            };
            p.mutate(&m, &cancel()).await.unwrap();
            if step % 37 == 0 {
                offtray_testkit::conformance::run_sync(&p, &mut mirror, 4, &cancel())
                    .await
                    .unwrap();
            }
        }
        incremental(&p, &mut mirror).await;
        assert_eq!(mirror.messages, truth(&server), "{model:?}");
        // A fresh full sync agrees too.
        let mut full = Mirror::new();
        initial(&p, &mut full, 50).await;
        assert_eq!(full.messages, truth(&server));
    }
}

#[tokio::test]
async fn mutation_semantics_per_model() {
    // Folders: a move re-keys; a repeat is a noop; remove_mailbox is unsupported.
    let server = demo_server(Persona::Personal, MailboxModel::Folders);
    let p = connected(&server).await;
    let key = inbox_keys(&server)[0].clone();
    let user = server.mailbox_key_by_name("Receipts").unwrap();
    let out = p
        .mutate(
            &ProviderMutation::Move {
                keys: vec![key.clone()],
                to_mailbox_key: user.clone(),
            },
            &cancel(),
        )
        .await
        .unwrap();
    let new_key = out.items[0].new_key.clone().unwrap();
    assert_ne!(new_key, key);
    assert_eq!(out.items[0].new_mailbox_key.as_deref(), Some(user.as_str()));
    assert!(server.message(&key).is_none());
    assert!(server.message(&new_key).is_some());
    let again = p
        .mutate(
            &ProviderMutation::Move {
                keys: vec![new_key.clone()],
                to_mailbox_key: user.clone(),
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(again.items[0].status, MutationItemStatus::Noop);
    assert_eq!(
        category(
            p.mutate(
                &ProviderMutation::RemoveMailbox {
                    keys: vec![new_key.clone()],
                    mailbox_key: user.clone()
                },
                &cancel()
            )
            .await
        ),
        ErrorCategory::Unsupported
    );
    assert_eq!(
        category(
            p.mutate(
                &ProviderMutation::Move {
                    keys: vec![new_key],
                    to_mailbox_key: "F999".into()
                },
                &cancel()
            )
            .await
        ),
        ErrorCategory::NotFound
    );
    let empty = p
        .mutate(&ProviderMutation::Archive { keys: vec![] }, &cancel())
        .await
        .unwrap();
    assert_eq!(empty.items, Vec::new());

    // Labels: archive drops INBOX only, protected labels are refused.
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = connected(&server).await;
    let key = inbox_keys(&server)[0].clone();
    let before = server.message(&key).unwrap().mailbox_keys;
    p.mutate(
        &ProviderMutation::Archive {
            keys: vec![key.clone()],
        },
        &cancel(),
    )
    .await
    .unwrap();
    let after = server.message(&key).unwrap().mailbox_keys;
    assert_eq!(
        after,
        before
            .into_iter()
            .filter(|k| k != "INBOX")
            .collect::<Vec<_>>()
    );
    for (m, expected) in [
        (
            ProviderMutation::Move {
                keys: vec![key.clone()],
                to_mailbox_key: "SENT".into(),
            },
            ErrorCategory::Permanent,
        ),
        (
            ProviderMutation::AddMailbox {
                keys: vec![key.clone()],
                mailbox_key: "DRAFT".into(),
            },
            ErrorCategory::Permanent,
        ),
        (
            ProviderMutation::Move {
                keys: vec![key.clone()],
                to_mailbox_key: "Label_999".into(),
            },
            ErrorCategory::NotFound,
        ),
    ] {
        assert_eq!(category(p.mutate(&m, &cancel()).await), expected, "{m:?}");
    }
}

#[tokio::test]
async fn replies_join_the_native_thread() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let parent = server.all_messages().into_iter().next().unwrap();
    let id = parent.headers.message_id.clone().unwrap();
    let from = EmailAddress {
        name: None,
        address: "tester@mock-test.example".into(),
    };
    let raw = compose(&Compose {
        message_id: "<thread-join@mock-test.example>",
        date_ms: now().as_millis(),
        from: &from,
        to: &[server.owner()],
        subject: "Re: thread",
        text: "joining",
        in_reply_to: Some(&id),
        references: std::slice::from_ref(&id),
    });
    let key = server
        .deliver(Bytes::from(raw), &DeliverOptions::default())
        .unwrap();
    assert_eq!(server.message(&key).unwrap().thread_key, parent.thread_key);
    // And a reply to the delivered reply stays in the same thread.
    let raw2 = compose(&Compose {
        message_id: "<thread-join-2@mock-test.example>",
        date_ms: now().as_millis(),
        from: &from,
        to: &[server.owner()],
        subject: "Re: thread",
        text: "joining again",
        in_reply_to: Some("<thread-join@mock-test.example>"),
        references: &["<thread-join@mock-test.example>".to_owned()],
    });
    let key2 = server
        .deliver(Bytes::from(raw2), &DeliverOptions::default())
        .unwrap();
    assert_eq!(server.message(&key2).unwrap().thread_key, parent.thread_key);
}

#[tokio::test]
async fn mailbox_changes_per_model() {
    for model in MODELS {
        let server = demo_server(Persona::Personal, model);
        let p = connected(&server).await;
        let mut mirror = Mirror::new();
        initial(&p, &mut mirror, 50).await;
        let travel = server.mailbox_key_by_name("Travel").unwrap();
        let members = mirror
            .messages
            .values()
            .filter(|m| m.mailbox_keys.contains(&travel))
            .count();
        assert!(members > 0);
        let house = server.mailbox_key_by_name("House").unwrap();
        server.rename_mailbox(&house, "Home").unwrap();
        let child = server.mailbox_key_by_name("Renovation").unwrap();
        let created = server.create_mailbox("Ideas", Some(&house)).unwrap();
        incremental(&p, &mut mirror).await;
        assert_eq!(mirror.mailboxes[&house].path, vec!["Home"]);
        assert_eq!(mirror.mailboxes[&child].path, vec!["Home", "Renovation"]);
        assert_eq!(mirror.mailboxes[&created].path, vec!["Home", "Ideas"]);
        assert_eq!(
            mirror.mailboxes[&created].parent_key.as_deref(),
            Some(house.as_str())
        );
        server.delete_mailbox(&travel).unwrap();
        let run = incremental(&p, &mut mirror).await;
        assert!(!mirror.mailboxes.contains_key(&travel));
        let removed = run
            .changes()
            .filter(|c| matches!(c, SyncChange::MessageRemove { .. }))
            .count();
        assert_eq!(
            removed,
            if model == MailboxModel::Folders {
                members
            } else {
                0
            }
        );
        assert_eq!(mirror.messages, truth(&server));
        let inbox = server.role_key(MailboxRole::Inbox).unwrap();
        assert_eq!(
            server.delete_mailbox(&inbox).unwrap_err().category,
            ErrorCategory::Permanent
        );
        assert_eq!(
            server.delete_mailbox("nope").unwrap_err().category,
            ErrorCategory::NotFound
        );
        let reset = server.reset_mailbox(&inbox);
        assert_eq!(reset.is_ok(), model == MailboxModel::Folders);
    }
}

#[tokio::test]
async fn failure_injection_matrix() {
    let categories = [
        ErrorCategory::Auth,
        ErrorCategory::Transient,
        ErrorCategory::RateLimited,
        ErrorCategory::Conflict,
        ErrorCategory::NotFound,
        ErrorCategory::Permanent,
        ErrorCategory::Tls,
        ErrorCategory::Ambiguous,
        ErrorCategory::InvalidCursor,
        ErrorCategory::Unsupported,
    ];
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = connected(&server).await;
    let key = inbox_keys(&server)[0].clone();
    let identity = server
        .list_identities()
        .into_iter()
        .find(|i| i.is_default)
        .unwrap();
    for op in Operation::ALL {
        for cat in categories {
            let rule = FailureRule::new(op, cat).retry_after(Duration::from_millis(1500));
            server.failures().inject(rule);
            let err = call(&p, op, &key, &identity.address, &identity.key)
                .await
                .expect_err("injected failure");
            assert_eq!(err.category, cat, "{op:?}");
            assert_eq!(err.retry_after, Some(Duration::from_millis(1500)));
            assert_eq!(
                err.diagnostic.as_deref(),
                Some(format!("injected:{}", op.as_str()).as_str())
            );
            assert!(!err.is_cancelled());
            // `times` defaults to one: the next call succeeds.
            call(&p, op, &key, &identity.address, &identity.key)
                .await
                .unwrap_or_else(|e| panic!("{op:?} after the injected failure: {e:?}"));
        }
    }
    // after_calls and times.
    server.failures().inject(
        FailureRule::new(Operation::ListMailboxes, ErrorCategory::RateLimited)
            .after_calls(1)
            .times(2),
    );
    assert!(p.list_mailboxes(&cancel()).await.is_ok());
    assert_eq!(
        category(p.list_mailboxes(&cancel()).await),
        ErrorCategory::RateLimited
    );
    assert_eq!(
        category(p.list_mailboxes(&cancel()).await),
        ErrorCategory::RateLimited
    );
    assert!(p.list_mailboxes(&cancel()).await.is_ok());
    // `any` operation, always, until removed.
    let id = server
        .failures()
        .inject(FailureRule::any(ErrorCategory::Transient).always());
    for _ in 0..3 {
        assert_eq!(
            category(p.list_identities(&cancel()).await),
            ErrorCategory::Transient
        );
        assert_eq!(
            category(p.fetch_raw(&key, &cancel()).await),
            ErrorCategory::Transient
        );
    }
    server.failures().remove(id);
    assert!(p.list_identities(&cancel()).await.is_ok());
    assert!(server.failures().calls(Operation::ListIdentities) > 3);
}

async fn call(
    p: &MockProvider,
    op: Operation,
    key: &str,
    from: &str,
    identity: &str,
) -> Result<(), offtray_contracts::provider::ProviderError> {
    let c = cancel();
    match op {
        Operation::Connect => p.connect(&c).await,
        Operation::ListMailboxes => p.list_mailboxes(&c).await.map(drop),
        Operation::ListIdentities => p.list_identities(&c).await.map(drop),
        Operation::Sync => p
            .sync(
                SyncRequest {
                    cursor: None,
                    since: None,
                    batch_size: 5,
                },
                &c,
            )
            .await
            .map(drop),
        Operation::FetchRaw => p.fetch_raw(key, &c).await.map(drop),
        Operation::Mutate => p
            .mutate(
                &ProviderMutation::SetFlags {
                    keys: vec![key.to_owned()],
                    add: vec![MutableFlag::Flagged],
                    remove: vec![],
                },
                &c,
            )
            .await
            .map(drop),
        Operation::SaveDraft => p
            .save_draft(
                SaveDraftRequest {
                    raw: fresh("matrix-draft"),
                    replace_key: None,
                },
                &c,
            )
            .await
            .map(drop),
        Operation::DeleteDraft => p.delete_draft("m0fffffff", &c).await,
        Operation::Send => p
            .send(
                SendRequest {
                    raw: fresh("matrix-send"),
                    envelope: Envelope {
                        from: from.to_owned(),
                        to: vec!["friend@mock-test.example".into()],
                    },
                    identity_key: identity.to_owned(),
                    draft_key: None,
                    message_id: "<matrix-send@mock-test.example>".into(),
                },
                &c,
            )
            .await
            .map(drop),
        Operation::WaitForChanges => {
            // Something to report, so a successful wait returns at once.
            p.server()
                .deliver(fresh("matrix-wait"), &DeliverOptions::default())
                .unwrap();
            p.wait_for_changes(&c).await.map(drop)
        }
    }
}

async fn settle(clock: &offtray_provider_mock::VirtualClock, timers: usize) {
    for _ in 0..1000 {
        if clock.pending_timers() >= timers {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("timer never registered");
}

#[tokio::test]
async fn latency_runs_on_the_virtual_clock_and_honours_cancel() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let clock = server.time().as_virtual().unwrap().clone();
    let p = Arc::new(connected(&server).await);
    server
        .failures()
        .set_latency(Some(Operation::ListIdentities), Duration::from_secs(5));
    let p2 = Arc::clone(&p);
    let task = tokio::spawn(async move { p2.list_identities(&cancel()).await });
    settle(&clock, 1).await;
    clock.advance(Duration::from_millis(4999));
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    clock.advance(Duration::from_millis(1));
    assert!(task.await.unwrap().is_ok());
    // Cancelled while waiting: prompt and distinguishable.
    let token = cancel();
    let t2 = token.clone();
    let p3 = Arc::clone(&p);
    let task = tokio::spawn(async move { p3.list_identities(&t2).await });
    settle(&clock, 1).await;
    token.cancel();
    let err = task.await.unwrap().unwrap_err();
    assert!(err.is_cancelled());
    // Latency for every operation.
    server
        .failures()
        .set_latency(Some(Operation::ListIdentities), Duration::ZERO);
    server.failures().set_latency(None, Duration::from_secs(1));
    let p4 = Arc::clone(&p);
    let task = tokio::spawn(async move { p4.list_mailboxes(&cancel()).await });
    settle(&clock, 1).await;
    clock.advance(Duration::from_secs(1));
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn stall_hangs_until_released() {
    let server = demo_server(Persona::Personal, MailboxModel::Folders);
    let p = Arc::new(connected(&server).await);
    let guard = server.failures().stall(Operation::Mutate);
    let key = inbox_keys(&server)[0].clone();
    let p2 = Arc::clone(&p);
    let task = tokio::spawn(async move {
        p2.mutate(&ProviderMutation::Archive { keys: vec![key] }, &cancel())
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!task.is_finished());
    guard.release();
    let out = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(out.items[0].status, MutationItemStatus::Applied);
}

#[tokio::test]
async fn bulk_mutation_can_fail_partially() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = connected(&server).await;
    let unread: Vec<String> = server
        .all_messages()
        .into_iter()
        .filter(|m| !m.flags.seen)
        .take(4)
        .map(|m| m.key)
        .collect();
    server.failures().fail_mutation_items(PartialFailure {
        keys: vec![],
        every: Some(2),
        category: ErrorCategory::Transient,
        times: 1,
    });
    let out = p
        .mutate(
            &ProviderMutation::SetFlags {
                keys: unread.clone(),
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &cancel(),
        )
        .await
        .unwrap();
    let statuses: Vec<_> = out.items.iter().map(|i| i.status).collect();
    assert_eq!(
        statuses,
        vec![
            MutationItemStatus::Applied,
            MutationItemStatus::Failed,
            MutationItemStatus::Applied,
            MutationItemStatus::Failed
        ]
    );
    assert_eq!(
        out.items[1].error.as_ref().unwrap().category,
        ErrorCategory::Transient
    );
    assert!(!server.message(&unread[1]).unwrap().flags.seen);
    assert!(server.message(&unread[0]).unwrap().flags.seen);
    // By key, and only for the next call.
    server.failures().fail_mutation_items(PartialFailure {
        keys: vec![unread[3].clone()],
        every: None,
        category: ErrorCategory::Conflict,
        times: 1,
    });
    let out = p
        .mutate(
            &ProviderMutation::SetFlags {
                keys: unread.clone(),
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert_eq!(out.items[3].status, MutationItemStatus::Failed);
    assert_eq!(out.items[1].status, MutationItemStatus::Applied);
}

fn send_request(server: &MockMailServer, label: &str, to: Vec<String>) -> SendRequest {
    let identity = server
        .list_identities()
        .into_iter()
        .find(|i| i.is_default)
        .unwrap();
    SendRequest {
        raw: fresh(label),
        envelope: Envelope {
            from: identity.address,
            to,
        },
        identity_key: identity.key,
        draft_key: None,
        message_id: format!("<{label}@mock-test.example>"),
    }
}

#[tokio::test]
async fn ambiguous_send_is_unknown_although_the_provider_accepted_it() {
    for model in MODELS {
        let server = demo_server(Persona::Personal, model);
        let p = connected(&server).await;
        server.failures().ambiguous_next_send(1);
        let label = format!("ambiguous-{model:?}");
        let out = p
            .send(
                send_request(&server, &label, vec!["friend@mock-test.example".into()]),
                &cancel(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, SendStatus::Unknown);
        assert_eq!(out.error.unwrap().category, ErrorCategory::Ambiguous);
        assert_eq!(
            server.sent_log().last().unwrap().outcome,
            SentOutcome::Ambiguous
        );
        // A labels provider saved its Sent copy; a folders adapter never appended one.
        let copies = server.find_keys_by_message_id(&format!("<{label}@mock-test.example>"));
        assert_eq!(copies.len(), usize::from(model == MailboxModel::Labels));
        // Only the next send.
        let ok = p
            .send(
                send_request(
                    &server,
                    &format!("{label}-2"),
                    vec!["a@mock-test.example".into()],
                ),
                &cancel(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status, SendStatus::Accepted);
    }
}

#[tokio::test]
async fn send_validates_identity_and_envelope_and_records_bcc_leaks() {
    let server = demo_server(Persona::Personal, MailboxModel::Folders);
    let p = connected(&server).await;
    let base = send_request(
        &server,
        "send-checks",
        vec!["a@mock-test.example".into(), "bcc@mock-test.example".into()],
    );
    let rejected = |r: SendRequest| {
        let p = &p;
        async move { p.send(r, &cancel()).await.unwrap() }
    };
    let mut unknown = base.clone();
    unknown.identity_key = "nope".into();
    let mut other_from = base.clone();
    other_from.envelope.from = "other@mock-test.example".into();
    let mut no_rcpt = base.clone();
    no_rcpt.envelope.to.clear();
    let mut bad_rcpt = base.clone();
    bad_rcpt.envelope.to = vec!["not an address".into()];
    let unconfirmed = server
        .list_identities()
        .into_iter()
        .find(|i| !i.provider_confirmed)
        .unwrap();
    let mut unconf = base.clone();
    unconf.identity_key = unconfirmed.key;
    unconf.envelope.from = unconfirmed.address;
    for r in [unknown, other_from, no_rcpt, bad_rcpt, unconf] {
        let out = rejected(r).await;
        assert_eq!(out.status, SendStatus::Rejected);
        assert_eq!(out.sent_copy, SentCopy::None);
        assert_eq!(out.error.unwrap().category, ErrorCategory::Permanent);
    }
    assert_eq!(server.sent_log(), Vec::new());
    let ok = p.send(base, &cancel()).await.unwrap();
    assert_eq!(ok.status, SendStatus::Accepted);
    assert_eq!(ok.sent_copy, SentCopy::Appended);
    let last = server.sent_log().last().cloned().unwrap();
    assert_eq!(
        last.envelope_to,
        vec!["a@mock-test.example", "bcc@mock-test.example"]
    );
    assert!(!last.raw_had_bcc_header);
    // A Bcc header the engine failed to strip is recorded as a leak.
    let mut leaky_raw = b"Bcc: bcc@mock-test.example\r\n".to_vec();
    leaky_raw.extend_from_slice(&fresh("leaky"));
    let mut leaky = send_request(&server, "leaky", vec!["a@mock-test.example".into()]);
    leaky.raw = Bytes::from(leaky_raw);
    p.send(leaky, &cancel()).await.unwrap();
    assert!(server.sent_log().last().unwrap().raw_had_bcc_header);
}

#[tokio::test]
async fn drafts_semantics() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = connected(&server).await;
    let draft = p
        .save_draft(
            SaveDraftRequest {
                raw: fresh("draft-send"),
                replace_key: None,
            },
            &cancel(),
        )
        .await
        .unwrap();
    let saved = server.message(&draft.key).unwrap();
    assert!(saved.flags.draft && saved.flags.seen);
    let mut req = send_request(
        &server,
        "draft-send-out",
        vec!["a@mock-test.example".into()],
    );
    req.draft_key = Some(draft.key.clone());
    p.send(req, &cancel()).await.unwrap();
    assert!(
        server.message(&draft.key).is_none(),
        "draft removed after send"
    );
    let inbox = inbox_keys(&server)[0].clone();
    assert_eq!(
        category(p.delete_draft(&inbox, &cancel()).await),
        ErrorCategory::Permanent
    );
    p.delete_draft("m99999999", &cancel()).await.unwrap();
}

#[tokio::test]
async fn revoked_credentials_fail_with_auth_until_restored() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = Arc::new(connected(&server).await);
    let mut mirror = Mirror::new();
    initial(&*p, &mut mirror, 50).await;
    let p2 = Arc::clone(&p);
    let waiting = tokio::spawn(async move { p2.wait_for_changes(&cancel()).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    server.revoke_credentials();
    assert_eq!(category(waiting.await.unwrap()), ErrorCategory::Auth);
    assert_eq!(category(p.connect(&cancel()).await), ErrorCategory::Auth);
    assert_eq!(
        category(p.list_mailboxes(&cancel()).await),
        ErrorCategory::Auth
    );
    assert_eq!(
        category(
            p.sync(
                SyncRequest {
                    cursor: None,
                    since: None,
                    batch_size: 5
                },
                &cancel()
            )
            .await
        ),
        ErrorCategory::Auth
    );
    server.restore_credentials();
    p.connect(&cancel()).await.unwrap();
    p.list_mailboxes(&cancel()).await.unwrap();
}

#[tokio::test]
async fn expired_and_truncated_histories_are_invalid_cursors() {
    let server = MockMailServer::builder()
        .dataset(DatasetSpec::Demo(Persona::Personal))
        .time(MockTime::virtual_at(now()))
        .max_log_entries(3)
        .build()
        .unwrap();
    let p = connected(&server).await;
    let mut mirror = Mirror::new();
    initial(&p, &mut mirror, 50).await;
    let cursor = mirror.cursor.clone();
    for i in 0..5 {
        server
            .deliver(fresh(&format!("trunc-{i}")), &DeliverOptions::default())
            .unwrap();
    }
    let stale = p
        .sync(
            SyncRequest {
                cursor,
                since: None,
                batch_size: 5,
            },
            &cancel(),
        )
        .await;
    assert_eq!(category(stale), ErrorCategory::InvalidCursor);
    let mut m2 = Mirror::new();
    initial(&p, &mut m2, 50).await;
    server.expire_cursors();
    let expired = offtray_testkit::conformance::run_sync(&p, &mut m2, 10, &cancel()).await;
    assert_eq!(category(expired), ErrorCategory::InvalidCursor);
    // A cursor from another server generation is refused too.
    let other = demo_server(Persona::Personal, MailboxModel::Labels);
    let mut m3 = Mirror::new();
    let op = connected(&other).await;
    initial(&op, &mut m3, 50).await;
    let later = MockMailServer::builder()
        .dataset(DatasetSpec::Demo(Persona::Personal))
        .anchor(Instant::from_millis(now().as_millis() + 1).unwrap())
        .build()
        .unwrap();
    let lp = connected(&later).await;
    let foreign = lp
        .sync(
            SyncRequest {
                cursor: m3.cursor.clone(),
                since: None,
                batch_size: 5,
            },
            &cancel(),
        )
        .await;
    assert_eq!(category(foreign), ErrorCategory::InvalidCursor);
}

#[tokio::test]
async fn chaos_duplicates_and_reorders_within_batch_size() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = connected(&server).await;
    let mut mirror = Mirror::new();
    initial(&p, &mut mirror, 50).await;
    server.set_chaos(Chaos {
        duplicate: true,
        reorder: true,
    });
    for i in 0..8 {
        server
            .deliver(fresh(&format!("chaos-{i}")), &DeliverOptions::default())
            .unwrap();
    }
    let run = offtray_testkit::conformance::run_sync(&p, &mut mirror, 100, &cancel())
        .await
        .unwrap();
    let ids = run.upsert_ids();
    assert!(ids.len() > 8, "nothing was duplicated");
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 8);
    let mut sorted = ids.clone();
    sorted.sort();
    assert_ne!(ids, sorted, "nothing was reordered");
    // Duplication never pushes a batch over batch_size.
    for i in 0..8 {
        server
            .deliver(fresh(&format!("chaos-b-{i}")), &DeliverOptions::default())
            .unwrap();
    }
    let run = offtray_testkit::conformance::run_sync(&p, &mut mirror, 6, &cancel())
        .await
        .unwrap();
    assert!(run.batches.iter().all(|b| b.changes.len() <= 6));
    assert_eq!(run.upsert_ids().iter().collect::<BTreeSet<_>>().len(), 8);
    assert_eq!(mirror.messages, truth(&server));
}

#[tokio::test]
async fn calls_before_connect_are_transient() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = MockProvider::new(server);
    assert_eq!(
        category(p.list_mailboxes(&cancel()).await),
        ErrorCategory::Transient
    );
    assert_eq!(
        category(p.wait_for_changes(&cancel()).await),
        ErrorCategory::Transient
    );
}

#[tokio::test]
async fn wait_for_changes_wakes_on_change_disconnect_and_window() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = Arc::new(connected(&server).await);
    let mut mirror = Mirror::new();
    initial(&*p, &mut mirror, 50).await;
    // Expired cursors are a change too: the next sync discovers invalid_cursor.
    server.expire_cursors();
    assert_eq!(
        p.wait_for_changes(&cancel()).await.unwrap(),
        ChangeWait::Changed
    );
    let mut mirror = Mirror::new();
    initial(&*p, &mut mirror, 50).await;
    let p2 = Arc::clone(&p);
    let waiting = tokio::spawn(async move { p2.wait_for_changes(&cancel()).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!waiting.is_finished());
    p.disconnect(&cancel()).await;
    assert_eq!(category(waiting.await.unwrap()), ErrorCategory::Transient);
    // A wait window returns Quiet on the virtual clock.
    let clock = server.time().as_virtual().unwrap().clone();
    let windowed = Arc::new(MockProvider::with_options(
        Arc::clone(&server),
        AdapterOptions {
            wait_window: Some(Duration::from_mins(29)),
            ..AdapterOptions::default()
        },
        None,
    ));
    windowed.connect(&cancel()).await.unwrap();
    let mut m = Mirror::new();
    initial(&*windowed, &mut m, 50).await;
    let w2 = Arc::clone(&windowed);
    let waiting = tokio::spawn(async move { w2.wait_for_changes(&cancel()).await });
    settle(&clock, 1).await;
    clock.advance(Duration::from_mins(29));
    assert_eq!(waiting.await.unwrap().unwrap(), ChangeWait::Quiet);
}

#[tokio::test]
async fn fetch_raw_never_changes_flags() {
    for model in MODELS {
        let server = demo_server(Persona::Work, model);
        let p = connected(&server).await;
        let before = truth(&server);
        let version = server.version();
        for key in before.keys() {
            p.fetch_raw(key, &cancel()).await.unwrap();
        }
        assert_eq!(truth(&server), before);
        assert_eq!(server.version(), version);
        assert_eq!(server.materialized_rows(), 0);
    }
}

#[tokio::test]
async fn version_bumps_only_on_real_changes() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = connected(&server).await;
    let v0 = server.version();
    let key = server
        .deliver(fresh("onchange"), &DeliverOptions::default())
        .unwrap();
    let set = ProviderMutation::SetFlags {
        keys: vec![key],
        add: vec![MutableFlag::Seen],
        remove: vec![],
    };
    p.mutate(&set, &cancel()).await.unwrap();
    p.mutate(&set, &cancel()).await.unwrap(); // noop
    p.list_mailboxes(&cancel()).await.unwrap();
    assert_eq!(server.version(), v0 + 2);
}

async fn live_run() -> (usize, Vec<String>, usize) {
    let server = demo_server(Persona::Work, MailboxModel::Labels);
    let clock = server.time().as_virtual().unwrap().clone();
    let p = connected(&server).await;
    let mut mirror = Mirror::new();
    initial(&p, &mut mirror, 50).await;
    server
        .start_live_demo(LiveDemoOptions {
            mean_interval: Duration::from_secs(60),
            max_messages: None,
        })
        .unwrap();
    for _ in 0..10 {
        clock.advance(Duration::from_secs(60));
        server.live_demo_idle().await;
    }
    server.stop_live_demo();
    let before = mirror.messages.len();
    let run = incremental(&p, &mut mirror).await;
    clock.advance(Duration::from_secs(600));
    tokio::time::sleep(Duration::from_millis(10)).await;
    let after = incremental(&p, &mut mirror).await;
    (
        mirror.messages.len() - before,
        run.upsert_ids(),
        after.changes().count(),
    )
}

#[tokio::test]
async fn live_demo_is_deterministic_on_the_virtual_clock_and_stops() {
    let a = live_run().await;
    let b = live_run().await;
    assert!(a.0 >= 5, "only {} arrivals in ten minutes", a.0);
    assert_eq!(a.1, b.1);
    assert_eq!(a.2, 0, "mail arrived after the live demo stopped");
}

#[tokio::test]
async fn live_demo_is_off_by_default_and_parks_on_a_timer() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let clock = server.time().as_virtual().unwrap().clone();
    let p = connected(&server).await;
    let mut mirror = Mirror::new();
    initial(&p, &mut mirror, 50).await;
    assert!(!server.live_demo_running());
    assert_eq!(clock.pending_timers(), 0, "nothing is scheduled when off");
    server
        .start_live_demo(LiveDemoOptions {
            mean_interval: Duration::from_secs(3600),
            max_messages: Some(1),
        })
        .unwrap();
    settle(&clock, 1).await;
    assert!(server.live_demo_running());
    assert_eq!(
        clock.pending_timers(),
        1,
        "exactly one sleeping timer, no polling"
    );
    let version = server.version();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        server.version(),
        version,
        "no work without the clock moving"
    );
    clock.advance(Duration::from_hours(2));
    server.live_demo_idle().await;
    assert!(!server.live_demo_running(), "max_messages reached");
    assert_eq!(clock.pending_timers(), 0);
    assert_eq!(incremental(&p, &mut mirror).await.upsert_ids().len(), 1);
}

#[tokio::test]
async fn adapter_live_demo_option_starts_and_stops_with_the_connection() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let p = MockProvider::with_options(
        Arc::clone(&server),
        AdapterOptions {
            live_demo: Some(LiveDemoOptions::default()),
            ..AdapterOptions::default()
        },
        None,
    );
    assert!(!server.live_demo_running());
    p.connect(&cancel()).await.unwrap();
    assert!(server.live_demo_running());
    p.disconnect(&cancel()).await;
    assert!(!server.live_demo_running());
}

#[tokio::test]
async fn deliver_options_and_append() {
    let server = demo_server(Persona::Personal, MailboxModel::Labels);
    let travel = server.mailbox_key_by_name("Travel").unwrap();
    let at = Instant::from_millis(now().as_millis() - 3_600_000).unwrap();
    let key = server
        .deliver(
            fresh("opts"),
            &DeliverOptions {
                mailbox_key: None,
                flags: offtray_contracts::provider::ProviderMessageFlags {
                    seen: true,
                    ..Default::default()
                },
                received_at: Some(at),
                labels: vec![travel.clone()],
            },
        )
        .unwrap();
    let m = server.message(&key).unwrap();
    assert!(m.flags.seen);
    assert_eq!(m.received_at, at);
    assert_eq!(m.mailbox_keys, vec!["INBOX".to_owned(), travel]);
    assert_eq!(m.headers.subject, "Fresh opts");
    assert!(m.snippet.is_some());
    assert_eq!(
        server
            .deliver(
                fresh("x"),
                &DeliverOptions {
                    mailbox_key: Some("nope".into()),
                    ..DeliverOptions::default()
                }
            )
            .unwrap_err()
            .category,
        ErrorCategory::NotFound
    );
    let sent = server.role_key(MailboxRole::Sent).unwrap();
    let appended = server
        .append(fresh("appended"), &sent, ProviderMessageFlags::default())
        .unwrap();
    assert_eq!(server.message(&appended).unwrap().mailbox_keys, vec![sent]);
    let from = EmailAddress {
        name: Some("Tester".into()),
        address: "tester@mock-test.example".into(),
    };
    let k = server.deliver_text(&from, "Hi there", "Text body").unwrap();
    let m = server.message(&k).unwrap();
    assert_eq!(m.headers.from, vec![from]);
    assert_eq!(m.headers.to, vec![server.owner()]);
    assert_eq!(m.snippet.as_deref(), Some("Text body"));
}
