//! Sync against the fake IMAP server: completeness, resumability, baseline,
//! incremental changes, UIDVALIDITY resets, folder changes, failures.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use std::collections::HashSet;
use std::time::Duration;

use common::{BASE, DAY, Profile, cancel, changes, drain, last_cursor, request, upserts};
use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{ProviderAdapter, SyncChange};
use offtray_provider_imap::keys::{mailbox_key, parse_message_key};
use offtray_testkit_protocols::{Fault, FaultAction, SyntheticMessage};

#[tokio::test]
async fn initial_sync_reports_folders_then_messages_inbox_first_newest_first() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 23, 0).await;
    h.seed("Sent", 4, 0).await;
    h.seed("Archive", 3, 0).await;
    let rich = SyntheticMessage::new("With attachment")
        .attachment("notes.txt")
        .references(&["<a@example.test>", "<b@example.test>"])
        .in_reply_to("<b@example.test>")
        .message_id("<m1@example.test>")
        .date_ms(BASE + 40 * DAY);
    h.deliver("INBOX", &rich, &["\\Seen", "\\Flagged"]).await;
    let adapter = h.connected().await;
    let batches = drain(&adapter, None, None, 7).await;
    assert!(batches.iter().all(|b| b.changes.len() <= 7));
    let all = changes(&batches);
    let first_message = all
        .iter()
        .position(|c| matches!(c, SyncChange::MessageUpsert { .. }))
        .unwrap();
    assert!(
        all[..first_message]
            .iter()
            .all(|c| matches!(c, SyncChange::MailboxUpsert { .. }))
    );
    assert_eq!(first_message, 6);
    let messages = upserts(&all);
    assert_eq!(messages.len(), 31);
    assert_eq!(
        messages
            .iter()
            .map(|m| &m.key)
            .collect::<HashSet<_>>()
            .len(),
        31
    );
    let inbox = mailbox_key("INBOX");
    assert!(
        messages[..24]
            .iter()
            .all(|m| m.mailbox_keys == vec![inbox.clone()])
    );
    let order: Vec<_> = messages[..24].iter().map(|m| m.received_at).collect();
    let mut sorted = order.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(order, sorted);
    let m = messages
        .iter()
        .find(|m| m.headers.subject == "With attachment")
        .unwrap();
    assert_eq!(m.thread_key, None);
    assert!(m.flags.seen && m.flags.flagged && !m.flags.answered && !m.flags.draft);
    assert_eq!(m.has_attachments, Some(true));
    assert_eq!(m.headers.message_id.as_deref(), Some("<m1@example.test>"));
    assert_eq!(m.headers.in_reply_to.as_deref(), Some("<b@example.test>"));
    assert_eq!(
        m.headers.references,
        vec!["<a@example.test>", "<b@example.test>"]
    );
    assert_eq!(m.headers.from[0].address, "sender@example.test");
    assert_eq!(m.headers.from[0].name.as_deref(), Some("Sender Example"));
    assert!(m.headers.date.is_some());
    assert_eq!(
        messages
            .iter()
            .find(|m| m.headers.subject == "INBOX 0")
            .unwrap()
            .has_attachments,
        Some(false)
    );
    // Identity is folder + UIDVALIDITY + UID, never Message-ID.
    let loc = parse_message_key(&m.key).unwrap();
    assert_eq!((loc.path.as_str(), loc.uid), ("INBOX", 24));
    // Metadata only, and only EXAMINE.
    let fetches = h.commands("UID FETCH").await;
    assert!(!fetches.iter().any(|c| c.args.contains("BODY.PEEK[]")));
    assert!(fetches.iter().any(|c| c.args.contains("HEADER.FIELDS")));
    assert!(h.commands("SELECT").await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn honours_the_since_window() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 10, 0).await;
    let adapter = h.connected().await;
    let batches = drain(&adapter, None, Some(BASE + 6 * DAY), 50).await;
    let mut subjects: Vec<_> = upserts(&changes(&batches))
        .into_iter()
        .map(|m| m.headers.subject)
        .collect();
    subjects.sort();
    assert_eq!(subjects, ["INBOX 6", "INBOX 7", "INBOX 8", "INBOX 9"]);
    h.finish().await;
}

#[tokio::test]
async fn resumes_from_every_intermediate_cursor_without_skipping_or_repeating() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 12, 0).await;
    h.seed("Archive", 5, 0).await;
    let adapter = h.connected().await;
    let full = drain(&adapter, None, None, 4).await;
    let expected: HashSet<String> = upserts(&changes(&full))
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(expected.len(), 17);
    for i in 0..full.len() - 1 {
        let committed: Vec<String> = upserts(&changes(&full[..=i]))
            .into_iter()
            .map(|m| m.key)
            .collect();
        let resumed: Vec<String> = upserts(&changes(
            &drain(&adapter, Some(full[i].cursor.clone()), None, 4).await,
        ))
        .into_iter()
        .map(|m| m.key)
        .collect();
        let combined: Vec<String> = committed.into_iter().chain(resumed).collect();
        assert_eq!(combined.len(), expected.len(), "cursor {i}");
        assert_eq!(combined.into_iter().collect::<HashSet<_>>(), expected);
    }
    h.finish().await;
}

#[tokio::test]
async fn resumes_mid_folder_with_batch_size_one() {
    let h = harness!(Profile::minimal());
    h.seed("INBOX", 5, 0).await;
    let adapter = h.connected().await;
    let batches = drain(&adapter, None, None, 1).await;
    let keys: Vec<String> = upserts(&changes(&batches))
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(keys.len(), 5);
    assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 5);
    h.finish().await;
}

#[tokio::test]
async fn mail_arriving_during_the_initial_sync_is_reported_exactly_once() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 10, 0).await;
    h.seed("Archive", 3, 0).await;
    let adapter = h.connected().await;
    let mut keys = Vec::new();
    let mut cursor = None;
    let mut delivered = false;
    loop {
        let batch = adapter
            .sync(request(cursor.clone(), None, 3), &cancel())
            .await
            .unwrap();
        keys.extend(upserts(&batch.changes).into_iter().map(|m| m.key));
        cursor = Some(batch.cursor.clone());
        if !delivered {
            delivered = true;
            h.deliver(
                "INBOX",
                &SyntheticMessage::new("late arrival").message_id("<late@example.test>"),
                &[],
            )
            .await;
        }
        if !batch.more {
            break;
        }
    }
    keys.extend(
        upserts(&changes(&drain(&adapter, cursor, None, 3).await))
            .into_iter()
            .map(|m| m.key),
    );
    assert_eq!(keys.len(), 14);
    assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 14);
    h.finish().await;
}

async fn incremental_new_flags_removed(profile: Profile, expect_changedsince: bool) {
    let h = harness!(profile);
    h.seed("INBOX", 5, 0).await;
    let adapter = h.connected().await;
    let initial = drain(&adapter, None, None, 50).await;
    let cursor = last_cursor(&initial);
    h.deliver(
        "INBOX",
        &SyntheticMessage::new("new one").message_id("<new@example.test>"),
        &[],
    )
    .await;
    h.set_flags_external("INBOX", "<INBOX-1@example.test>", &["\\Seen"])
        .await;
    h.remove_external("INBOX", "<INBOX-2@example.test>").await;
    let batches = drain(&adapter, cursor, None, 50).await;
    let all = changes(&batches);
    let new: Vec<_> = upserts(&all)
        .into_iter()
        .map(|m| m.headers.subject)
        .collect();
    assert_eq!(new, ["new one"]);
    let flag_changes: Vec<_> = all
        .iter()
        .filter_map(|c| match c {
            SyncChange::MessageFlags { key, flags } => Some((key.clone(), *flags)),
            _ => None,
        })
        .collect();
    let changed = flag_changes
        .iter()
        .find(|(k, _)| k.ends_with(":2"))
        .expect("flag change for UID 2");
    assert!(changed.1.seen && !changed.1.flagged);
    if expect_changedsince {
        // CONDSTORE reports exactly the changed message.
        assert_eq!(flag_changes.len(), 1);
        assert!(
            h.commands("UID FETCH")
                .await
                .iter()
                .any(|c| c.args.contains("CHANGEDSINCE"))
        );
    }
    let removed: Vec<_> = all
        .iter()
        .filter_map(|c| match c {
            SyncChange::MessageRemove { key } => Some(key.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(removed.len(), 1);
    assert!(removed[0].ends_with(":3"));
    // Quiet afterwards: nothing but (possibly) re-polled flags.
    let quiet = changes(&drain(&adapter, last_cursor(&batches), None, 50).await);
    assert!(
        quiet
            .iter()
            .all(|c| matches!(c, SyncChange::MessageFlags { .. }))
    );
    if expect_changedsince {
        assert!(quiet.is_empty(), "{quiet:?}");
    }
    h.finish().await;
}

#[tokio::test]
async fn incremental_with_condstore() {
    incremental_new_flags_removed(Profile::full(), true).await;
}

#[tokio::test]
async fn incremental_without_condstore_uses_a_bounded_repoll() {
    incremental_new_flags_removed(
        Profile {
            disable: vec!["CONDSTORE"],
            ..Profile::full()
        },
        false,
    )
    .await;
}

#[tokio::test]
async fn flag_repoll_is_bounded() {
    let mut h = harness!(Profile {
        disable: vec!["CONDSTORE"],
        ..Profile::full()
    });
    h.with_runtime(|r| r.flag_poll_limit = 4);
    h.seed("INBOX", 8, 0).await;
    let adapter = h.connected().await;
    let cursor = last_cursor(&drain(&adapter, None, None, 50).await);
    h.set_flags_external("INBOX", "<INBOX-7@example.test>", &["\\Flagged"])
        .await;
    let all = changes(&drain(&adapter, cursor, None, 50).await);
    let flags: Vec<_> = all
        .iter()
        .filter_map(|c| match c {
            SyncChange::MessageFlags { key, flags } if key.starts_with(&mailbox_key("INBOX")) => {
                Some((key.clone(), *flags))
            }
            _ => None,
        })
        .collect();
    assert!(flags.len() <= 4);
    assert!(flags.iter().any(|(k, f)| k.ends_with(":8") && f.flagged));
    h.finish().await;
}

#[tokio::test]
async fn uidvalidity_change_emits_mailbox_reset_then_resyncs() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 3, 0).await;
    let adapter = h.connected().await;
    let initial = drain(&adapter, None, None, 50).await;
    let old: HashSet<String> = upserts(&changes(&initial))
        .into_iter()
        .map(|m| m.key)
        .collect();
    h.reset_folder("INBOX").await;
    let inbox = mailbox_key("INBOX");
    let all = changes(&drain(&adapter, last_cursor(&initial), None, 50).await);
    let reset = all
        .iter()
        .position(|c| matches!(c, SyncChange::MailboxReset { mailbox_key: k } if *k == inbox))
        .expect("mailbox_reset");
    let after: Vec<_> = upserts(&all[reset + 1..])
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(after.len(), 3);
    assert!(after.iter().all(|k| !old.contains(k)));
    h.finish().await;
}

#[tokio::test]
async fn reports_folder_rename_and_delete() {
    let h = harness!(Profile::full());
    h.fakes
        .imap_create_folder(&h.imap, "Projects", None, true)
        .await
        .unwrap();
    h.seed("Projects", 2, 0).await;
    h.fakes
        .imap_create_folder(&h.imap, "Old", None, true)
        .await
        .unwrap();
    let adapter = h.connected().await;
    let initial = drain(&adapter, None, None, 50).await;
    h.fakes
        .imap_rename_folder(&h.imap, "Projects", "Projects 2026")
        .await
        .unwrap();
    h.fakes.imap_delete_folder(&h.imap, "Old").await.unwrap();
    let all = changes(&drain(&adapter, last_cursor(&initial), None, 50).await);
    assert!(all.contains(&SyncChange::MailboxRemove {
        mailbox_key: mailbox_key("Projects")
    }));
    assert!(all.contains(&SyncChange::MailboxRemove {
        mailbox_key: mailbox_key("Old")
    }));
    assert!(all.iter().any(
        |c| matches!(c, SyncChange::MailboxUpsert { mailbox } if mailbox.key == mailbox_key("Projects 2026"))
    ));
    let moved = upserts(&all)
        .into_iter()
        .filter(|m| m.mailbox_keys == vec![mailbox_key("Projects 2026")])
        .count();
    assert_eq!(moved, 2);
    h.finish().await;
}

#[tokio::test]
async fn rejects_an_unreadable_cursor_as_invalid_cursor() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    for bad in ["{\"version\":7}", "not json"] {
        let err = adapter
            .sync(request(Some(bad.to_owned()), None, 10), &cancel())
            .await
            .unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidCursor);
    }
    h.finish().await;
}

#[tokio::test]
async fn calls_before_connect_are_not_connected() {
    let h = harness!(Profile::full());
    let adapter = h.adapter();
    let err = adapter
        .sync(request(None, None, 10), &cancel())
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Transient);
    assert_eq!(
        h.fakes.imap_stats(&h.imap).await.unwrap().connection_count,
        0
    );
    h.finish().await;
}

#[tokio::test]
async fn a_single_dropped_connection_during_a_read_is_retried_once() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 6, 0).await;
    let adapter = h.connected().await;
    h.fakes
        .imap_inject_fault(
            &h.imap,
            &Fault::new(
                "UID FETCH",
                FaultAction::Drop {
                    after_untagged: None,
                },
            )
            .args_contains("ENVELOPE"),
        )
        .await
        .unwrap();
    let keys: HashSet<_> = upserts(&changes(&drain(&adapter, None, None, 50).await))
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(keys.len(), 6);
    assert_eq!(
        h.fakes.imap_stats(&h.imap).await.unwrap().connection_count,
        2
    );
    h.finish().await;
}

#[tokio::test]
async fn a_dropped_connection_mid_fetch_is_transient_and_the_sync_resumes() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 20, 0).await;
    let adapter = h.connected().await;
    let mut committed = Vec::new();
    let mut cursor = None;
    let mut error = None;
    for n in 0.. {
        match adapter
            .sync(request(cursor.clone(), None, 5), &cancel())
            .await
        {
            Ok(batch) => {
                committed.extend(upserts(&batch.changes).into_iter().map(|m| m.key));
                cursor = Some(batch.cursor.clone());
                if n == 0 {
                    // Twice: one drop is absorbed by the single retry of reads.
                    h.fakes
                        .imap_inject_fault(
                            &h.imap,
                            &Fault::new(
                                "UID FETCH",
                                FaultAction::Drop {
                                    after_untagged: Some(2),
                                },
                            )
                            .args_contains("ENVELOPE")
                            .times(2),
                        )
                        .await
                        .unwrap();
                }
                if !batch.more {
                    break;
                }
            }
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    let error = error.expect("a transient failure");
    assert_eq!(error.category, ErrorCategory::Transient);
    assert!(!error.is_cancelled());
    let resumed: Vec<_> = upserts(&changes(&drain(&adapter, cursor, None, 5).await))
        .into_iter()
        .map(|m| m.key)
        .collect();
    let all: Vec<_> = committed.into_iter().chain(resumed).collect();
    assert_eq!(all.len(), 20);
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), 20);
    h.finish().await;
}

#[tokio::test]
async fn cancellation_during_a_slow_response_is_prompt_and_the_adapter_recovers() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 3, 0).await;
    let adapter = h.connected().await;
    h.fakes
        .imap_inject_fault(
            &h.imap,
            &Fault::new("UID SEARCH", FaultAction::Delay { ms: 3_000 }),
        )
        .await
        .unwrap();
    let token = cancel();
    let child = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        child.cancel();
    });
    let started = std::time::Instant::now();
    let err = adapter
        .sync(request(None, None, 10), &token)
        .await
        .unwrap_err();
    assert!(err.is_cancelled());
    assert!(started.elapsed() < Duration::from_secs(1));
    let batches = drain(&adapter, None, None, 10).await;
    assert_eq!(upserts(&changes(&batches)).len(), 3);
    h.finish().await;
}

#[tokio::test]
async fn fetch_raw_uses_body_peek_and_leaves_seen_untouched() {
    let h = harness!(Profile::full());
    h.deliver(
        "INBOX",
        &SyntheticMessage::new("Raw me")
            .body("Body text.")
            .message_id("<raw@example.test>"),
        &[],
    )
    .await;
    let adapter = h.connected().await;
    let key = upserts(&changes(&drain(&adapter, None, None, 10).await))[0]
        .key
        .clone();
    let raw = adapter.fetch_raw(&key, &cancel()).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("Subject: Raw me"));
    assert!(text.contains("Body text."));
    assert!(!h.messages("INBOX").await[0].has_flag("\\Seen"));
    assert!(
        h.commands("UID FETCH")
            .await
            .iter()
            .any(|c| c.args.contains("BODY.PEEK[]"))
    );
    h.finish().await;
}

#[tokio::test]
async fn fetch_raw_is_not_found_when_gone_or_reset() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 2, 0).await;
    let adapter = h.connected().await;
    let keys: Vec<_> = upserts(&changes(&drain(&adapter, None, None, 10).await))
        .into_iter()
        .map(|m| m.key)
        .collect();
    h.remove_external("INBOX", "<INBOX-1@example.test>").await;
    let gone = keys.iter().find(|k| k.ends_with(":2")).unwrap();
    assert_eq!(
        adapter
            .fetch_raw(gone, &cancel())
            .await
            .unwrap_err()
            .category,
        ErrorCategory::NotFound
    );
    h.reset_folder("INBOX").await;
    let first = keys.iter().find(|k| k.ends_with(":1")).unwrap();
    assert_eq!(
        adapter
            .fetch_raw(first, &cancel())
            .await
            .unwrap_err()
            .category,
        ErrorCategory::NotFound
    );
    assert_eq!(
        adapter
            .fetch_raw("garbage", &cancel())
            .await
            .unwrap_err()
            .category,
        ErrorCategory::NotFound
    );
    h.finish().await;
}

/// Topic signals (ADR 0025) come with the metadata fetch (folded, bounded,
/// first field wins) and never from anything else.
#[tokio::test]
async fn list_and_automation_headers_reach_the_message_headers() {
    let h = harness!(Profile::full());
    let list = SyntheticMessage::new("List")
        .message_id("<list@example.test>")
        .header("List-Id", "Dev\r\n <dev.lists.example.test>")
        .header("List-Id", "<second.example.test>")
        .header("List-Post", "<mailto:dev@lists.example.test>")
        .header("List-Unsubscribe", "<mailto:leave@lists.example.test>");
    let bulk = SyntheticMessage::new("Bulk")
        .message_id("<bulk@example.test>")
        .header("Precedence", "bulk")
        .header("List-Post", "NO")
        .header("Auto-Submitted", "auto-replied")
        .header("List-Unsubscribe", " ");
    let long = SyntheticMessage::new("Long")
        .message_id("<long@example.test>")
        .header("List-Id", &format!("<{}.example.test>", "y".repeat(600)));
    let plain = SyntheticMessage::new("Plain").message_id("<plain@example.test>");
    for m in [&list, &bulk, &long, &plain] {
        h.deliver("INBOX", m, &[]).await;
    }
    let adapter = h.connected().await;
    let batches = drain(&adapter, None, None, 50).await;
    let got: std::collections::HashMap<String, _> = upserts(&changes(&batches))
        .into_iter()
        .map(|m| (m.headers.message_id.clone().unwrap(), m.headers))
        .collect();
    let l = &got["<list@example.test>"];
    assert_eq!(l.list_id.as_deref(), Some("Dev <dev.lists.example.test>"));
    assert!(l.list_post && l.list_unsubscribe);
    let b = &got["<bulk@example.test>"];
    assert_eq!(b.precedence.as_deref(), Some("bulk"));
    assert_eq!(b.auto_submitted.as_deref(), Some("auto-replied"));
    assert!(!b.list_post && !b.list_unsubscribe);
    let long = got["<long@example.test>"].list_id.clone().unwrap();
    assert!(long.len() <= offtray_contracts::provider::HEADER_SIGNAL_MAX);
    let p = &got["<plain@example.test>"];
    assert_eq!(p.list_id, None);
    assert!(!p.list_post && !p.list_unsubscribe);
}
