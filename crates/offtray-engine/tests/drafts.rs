//! Provider draft synchronization (ADR 0023) against the mock provider:
//! debounced saves, replacement without duplicates, retries, ambiguous and
//! interrupted saves, crash leftovers, drafts made and deleted elsewhere,
//! provider-side edits with and without unsaved local edits, delete after
//! send and on discard, accounts without server drafts.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::many_single_char_names,
    clippy::assert_is_empty
)]

mod common;

use std::time::Duration;

use bytes::Bytes;
use common::*;
use offtray_contracts::api::{CreateDraftRequest, SendDraftRequest, UpdateDraftRequest, ViewId};
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{
    Draft, DraftContentPatch, DraftKind, DraftSyncState, MailboxRole, OutboxStatus,
};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::{AccountId, DraftId, Instant};
use offtray_contracts::provider::ProviderMessageFlags;
use offtray_engine::DraftAttachmentUpload;
use offtray_provider_mock::{DatasetSpec, FailureRule, MockMailServer, Operation, SystemFolder};
use offtray_storage::repos::drafts::DraftSyncInfo;

/* ---------------------------------------------------------------- helpers */

/// Drafts at the provider: (key, subject, Message-ID).
fn provider_drafts(server: &MockMailServer) -> Vec<(String, String, Option<String>)> {
    let drafts = server.role_key(MailboxRole::Drafts).unwrap();
    server
        .all_messages()
        .into_iter()
        .filter(|m| m.mailbox_keys.contains(&drafts))
        .map(|m| (m.key, m.headers.subject, m.headers.message_id))
        .collect()
}

fn with_subject(server: &MockMailServer, subject: &str) -> Vec<(String, String, Option<String>)> {
    provider_drafts(server)
        .into_iter()
        .filter(|d| d.1 == subject)
        .collect()
}

async fn new_draft(h: &Harness, account: &AccountId, subject: &str) -> Draft {
    h.engine
        .create_draft(CreateDraftRequest {
            account_id: account.clone(),
            kind: DraftKind::New,
            in_reply_to_message_id: None,
            content: Some(DraftContentPatch {
                to: Some(vec![addr("friend@example.org")]),
                subject: Some(subject.to_owned()),
                body_text: Some("Draft text.".to_owned()),
                ..DraftContentPatch::default()
            }),
        })
        .await
        .unwrap()
}

async fn edit(h: &Harness, draft: &DraftId, subject: &str) -> Draft {
    let current = get(h, draft).await.unwrap();
    let mut c = current.content();
    c.subject = subject.to_owned();
    h.engine
        .update_draft(
            draft,
            UpdateDraftRequest {
                expected_revision: current.revision,
                content: c,
            },
        )
        .await
        .unwrap()
}

async fn get(h: &Harness, draft: &DraftId) -> Option<Draft> {
    let d = draft.clone();
    h.store
        .read(move |rx| rx.drafts().get(&d, None))
        .await
        .unwrap()
}

async fn info(h: &Harness, draft: &DraftId) -> DraftSyncInfo {
    let d = draft.clone();
    h.store
        .read(move |rx| rx.drafts().sync_info(&d))
        .await
        .unwrap()
        .unwrap()
}

async fn local_drafts(h: &Harness, account: &AccountId) -> Vec<Draft> {
    let a = account.clone();
    h.store
        .read(move |rx| rx.drafts().list(Some(&a)))
        .await
        .unwrap()
}

/// Lets the debounce elapse.
async fn quiet(h: &Harness) {
    h.advance(Duration::from_secs(6), Duration::from_secs(1))
        .await;
}

/// Stop at the first save. Advancing a full second past the debounce can
/// let the retry finish before the test inspects the failed attempt.
async fn failed_save(h: &Harness, draft: &DraftId) -> Instant {
    let first = info(h, draft).await.push_after.expect("save scheduled");
    h.clock.set(first);
    eventually("first save reported an error", || async {
        get(h, draft).await.unwrap().sync_state == DraftSyncState::Error
    })
    .await;
    let state = info(h, draft).await;
    assert_eq!(state.push_attempts, 1);
    let retry = state.push_after.expect("retry scheduled");
    let delay = retry.duration_since(first).unwrap();
    let base = h.options.retry_policy.base;
    assert!(
        (base / 2..=base).contains(&delay),
        "first retry in {delay:?}"
    );
    retry
}

async fn synced_draft(h: &Harness, draft: &DraftId) {
    let d = draft.clone();
    eventually("draft saved at the provider", || async {
        get(h, &d)
            .await
            .is_some_and(|x| x.sync_state == DraftSyncState::Synced)
    })
    .await;
}

/// Syncs and waits until the provider copy of `draft` is linked.
async fn linked(h: &Harness, account: &AccountId, server: &MockMailServer, draft: &DraftId) {
    h.engine.request_sync(account).await.unwrap();
    h.synced(account, server).await;
    let d = draft.clone();
    eventually("provider copy linked", || async {
        info(h, &d).await.provider_linked_key.is_some()
    })
    .await;
}

fn raw(message_id: &str, subject: &str, to: &str, body: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: {message_id}\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\n\
         From: Owner <owner@example.com>\r\nTo: {to}\r\nSubject: {subject}\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    ))
}

fn draft_flags() -> ProviderMessageFlags {
    ProviderMessageFlags {
        seen: true,
        draft: true,
        ..ProviderMessageFlags::default()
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

fn calls(server: &MockMailServer, op: Operation) -> u64 {
    server.failures().calls(op)
}

/* ------------------------------------------------------------------ push */

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edits_are_saved_after_a_quiet_period_and_replaced_without_duplicates() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let saves = calls(&server, Operation::SaveDraft);
    let d = new_draft(&h, &id, "Zq Agenda").await;
    assert_eq!(d.sync_state, DraftSyncState::Syncing);
    assert!(!d.sync_conflict);
    settle().await;
    assert_eq!(
        calls(&server, Operation::SaveDraft),
        saves,
        "saved before the debounce"
    );
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    let first = with_subject(&server, "Zq Agenda");
    assert_eq!(first.len(), 1);
    let mid = first[0].2.clone().unwrap();
    let i = info(&h, &d.id).await;
    let token = i.provider_token.clone().unwrap();
    assert_eq!(mid, i.provider_message_id.clone().unwrap());
    assert!(mid.starts_with(&format!("<{token}.1@")), "{mid}");
    assert_eq!(i.provider_draft_key.as_deref(), Some(first[0].0.as_str()));

    edit(&h, &d.id, "Zq Agenda, v2").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    assert!(
        with_subject(&server, "Zq Agenda").is_empty(),
        "old copy left behind"
    );
    let second = with_subject(&server, "Zq Agenda, v2");
    assert_eq!(second.len(), 1);
    assert!(
        second[0]
            .2
            .as_deref()
            .unwrap()
            .starts_with(&format!("<{token}.2@"))
    );
    assert_eq!(calls(&server, Operation::SaveDraft), saves + 2);
    let i = info(&h, &d.id).await;
    assert_eq!(i.provider_linked_key.as_deref(), Some(second[0].0.as_str()));
    assert_eq!(i.provider_revision, i.revision);
    // Not imported back as a second draft, and counted once in Drafts.
    assert_eq!(
        local_drafts(&h, &id)
            .await
            .iter()
            .filter(|x| x.subject.starts_with("Zq Agenda"))
            .count(),
        1
    );
    let counts = h
        .store
        .read(|rx| rx.conversations().counts())
        .await
        .unwrap();
    let all_local = h
        .store
        .read(|rx| rx.drafts().list(None))
        .await
        .unwrap()
        .len() as u64;
    assert_eq!(counts.totals[&ViewId::Drafts], all_local);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continuous_typing_is_coalesced_and_saved_within_the_deadline() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let saves = calls(&server, Operation::SaveDraft);
    let d = new_draft(&h, &id, "Zq Typing 0").await;
    for i in 1..=12 {
        h.advance(Duration::from_secs(3), Duration::from_secs(1))
            .await;
        edit(&h, &d.id, &format!("Zq Typing {i}")).await;
    }
    // 36 s of edits 3 s apart: the 30 s deadline forced one save, no more.
    let during = calls(&server, Operation::SaveDraft) - saves;
    assert!((1..=2).contains(&during), "{during} saves while typing");
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    let all = provider_drafts(&server);
    let mine: Vec<_> = all
        .iter()
        .filter(|x| x.1.starts_with("Zq Typing"))
        .collect();
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].1, "Zq Typing 12");
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_save_reports_error_and_is_retried() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    server.failures().inject(FailureRule::new(
        Operation::SaveDraft,
        ErrorCategory::Transient,
    ));
    let d = new_draft(&h, &id, "Zq Retry me").await;
    let retry = failed_save(&h, &d.id).await;
    assert!(with_subject(&server, "Zq Retry me").is_empty());
    h.clock.set(retry);
    synced_draft(&h, &d.id).await;
    assert_eq!(with_subject(&server, "Zq Retry me").len(), 1);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ambiguous_save_is_retried_without_leaving_a_duplicate() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    // The first save stores the copy but the answer is lost.
    server.failures().ambiguous_next_draft_save(1);
    let d = new_draft(&h, &id, "Zq Maybe saved").await;
    let retry = failed_save(&h, &d.id).await;
    assert_eq!(with_subject(&server, "Zq Maybe saved").len(), 1);
    // The retry stores a second copy (seq 2); reconciliation deletes seq 1.
    h.clock.set(retry);
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    eventually("leftover deleted", || async {
        h.engine.request_sync(&id).await.unwrap();
        with_subject(&server, "Zq Maybe saved").len() == 1
    })
    .await;
    let token = info(&h, &d.id).await.provider_token.unwrap();
    let left = with_subject(&server, "Zq Maybe saved");
    assert!(
        left[0]
            .2
            .as_deref()
            .unwrap()
            .starts_with(&format!("<{token}.2@"))
    );
    assert_eq!(
        local_drafts(&h, &id)
            .await
            .iter()
            .filter(|x| x.subject == "Zq Maybe saved")
            .count(),
        1
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_interrupted_by_shutdown_is_saved_once_after_restart() {
    let mut h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let stall = server.failures().stall(Operation::SaveDraft);
    let d = new_draft(&h, &id, "Zq Interrupted").await;
    quiet(&h).await;
    eventually("save in flight", || async {
        info(&h, &d.id).await.provider_seq == 1
    })
    .await;
    settle().await;
    h.restart().await;
    stall.release();
    h.start().await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    assert_eq!(with_subject(&server, "Zq Interrupted").len(), 1);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_between_storing_and_recording_is_repaired() {
    let mut h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Crash").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    let first_key = with_subject(&server, "Zq Crash")[0].0.clone();
    // Simulate: the next save committed seq 2, the provider stored that
    // copy, and the process died before recording its key.
    h.engine.stop().await;
    let i = info(&h, &d.id).await;
    let token = i.provider_token.clone().unwrap();
    let mid = format!("<{token}.2@example.com>");
    let (dd, rev, t, m) = (d.id.clone(), i.revision, token.clone(), mid.clone());
    assert!(
        h.store
            .transaction(move |tx| tx.drafts().begin_push(&dd, rev, &t, 2, &m))
            .await
            .unwrap()
    );
    let drafts_mb = server.role_key(MailboxRole::Drafts).unwrap();
    let new_key = server
        .append(
            raw(&mid, "Zq Crash", "friend@example.org", "Draft text."),
            &drafts_mb,
            draft_flags(),
        )
        .unwrap();
    h.restart().await;
    h.start().await;
    // Sync sees seq 2: it is adopted as the current copy and seq 1 (the old
    // copy) is deleted; the unconfirmed revision is saved once more.
    eventually("one copy left", || async {
        h.engine.request_sync(&id).await.unwrap();
        h.advance(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        let left = with_subject(&server, "Zq Crash");
        left.len() == 1 && server.message(&first_key).is_none()
    })
    .await;
    synced_draft(&h, &d.id).await;
    let left = with_subject(&server, "Zq Crash");
    assert!(
        left[0]
            .2
            .as_deref()
            .unwrap()
            .starts_with(&format!("<{token}."))
    );
    assert!(server.message(&new_key).is_none() || left[0].0 == new_key);
    assert_eq!(
        local_drafts(&h, &id)
            .await
            .iter()
            .filter(|x| x.subject == "Zq Crash")
            .count(),
        1
    );
    h.engine.stop().await;
}

/* ------------------------------------------------------------------ pull */

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drafts_made_elsewhere_are_imported_editable_and_removed_when_deleted_elsewhere() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let drafts_mb = server.role_key(MailboxRole::Drafts).unwrap();
    let key = server
        .append(
            raw(
                "<phone-1@client.example.net>",
                "Zq From my phone",
                "Pat <pat@example.org>",
                "Written elsewhere.",
            ),
            &drafts_mb,
            draft_flags(),
        )
        .unwrap();
    h.engine.request_sync(&id).await.unwrap();
    h.synced(&id, &server).await;
    let imported = local_drafts(&h, &id)
        .await
        .into_iter()
        .find(|d| d.subject == "Zq From my phone")
        .expect("imported");
    assert_eq!(imported.sync_state, DraftSyncState::Synced);
    assert_eq!(imported.to[0].address, "pat@example.org");
    assert!(imported.body_text.contains("Written elsewhere."));
    assert_eq!(
        info(&h, &imported.id).await.provider_draft_key.as_deref(),
        Some(key.as_str())
    );
    // Counted once in the Drafts view.
    let counts = h
        .store
        .read(|rx| rx.conversations().counts())
        .await
        .unwrap();
    let all_local = h
        .store
        .read(|rx| rx.drafts().list(None))
        .await
        .unwrap()
        .len() as u64;
    assert_eq!(counts.totals[&ViewId::Drafts], all_local);

    // Editing it in Offtray replaces the provider copy.
    edit(&h, &imported.id, "Zq From my phone, edited").await;
    quiet(&h).await;
    synced_draft(&h, &imported.id).await;
    linked(&h, &id, &server, &imported.id).await;
    assert!(server.message(&key).is_none(), "the original copy remains");
    assert_eq!(with_subject(&server, "Zq From my phone, edited").len(), 1);

    // Deleted elsewhere: gone locally too.
    let current = with_subject(&server, "Zq From my phone, edited")[0]
        .0
        .clone();
    server.expunge(&[current]);
    h.engine.request_sync(&id).await.unwrap();
    eventually("removed locally", || async {
        get(&h, &imported.id).await.is_none()
    })
    .await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_edit_without_local_changes_is_adopted() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Shared").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    let before = info(&h, &d.id).await;
    let old_key = before.provider_linked_key.clone().unwrap();
    // Another client re-saves the draft under the same Message-ID.
    let drafts_mb = server.role_key(MailboxRole::Drafts).unwrap();
    let mid = before.provider_message_id.clone().unwrap();
    let new_key = server
        .append(
            raw(
                &mid,
                "Zq Shared, edited elsewhere",
                "friend@example.org",
                "Changed.",
            ),
            &drafts_mb,
            draft_flags(),
        )
        .unwrap();
    server.expunge(&[old_key]);
    h.engine.request_sync(&id).await.unwrap();
    eventually("adopted", || async {
        get(&h, &d.id).await.unwrap().subject == "Zq Shared, edited elsewhere"
    })
    .await;
    let after = get(&h, &d.id).await.unwrap();
    assert_eq!(after.revision, d.revision + 1);
    assert_eq!(after.sync_state, DraftSyncState::Synced);
    assert!(!after.sync_conflict);
    assert_eq!(
        info(&h, &d.id).await.provider_linked_key.as_deref(),
        Some(new_key.as_str())
    );
    assert_eq!(
        local_drafts(&h, &id)
            .await
            .iter()
            .filter(|x| x.subject.starts_with("Zq Shared"))
            .count(),
        1
    );
    // An open composer still holding the old revision gets a conflict, not an overwrite.
    let mut stale = d.content();
    stale.subject = "Stale write".to_owned();
    let e = h
        .engine
        .update_draft(
            &d.id,
            UpdateDraftRequest {
                expected_revision: d.revision,
                content: stale,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, offtray_contracts::ApiErrorCode::Conflict);
    assert_eq!(
        e.current_draft.unwrap().subject,
        "Zq Shared, edited elsewhere"
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_edit_during_local_edits_keeps_both_versions() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Both").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    let before = info(&h, &d.id).await;
    // A local edit, not yet saved at the provider...
    edit(&h, &d.id, "Zq Both, local version").await;
    // ...while another client re-saves the provider copy.
    let drafts_mb = server.role_key(MailboxRole::Drafts).unwrap();
    let mid = before.provider_message_id.clone().unwrap();
    server
        .append(
            raw(
                &mid,
                "Zq Both, remote version",
                "friend@example.org",
                "Remote.",
            ),
            &drafts_mb,
            draft_flags(),
        )
        .unwrap();
    server.expunge(&[before.provider_linked_key.clone().unwrap()]);
    h.engine.request_sync(&id).await.unwrap();
    eventually("both versions kept", || async {
        let all = local_drafts(&h, &id).await;
        all.iter().any(|x| x.subject == "Zq Both, remote version")
            && all.iter().any(|x| x.subject == "Zq Both, local version")
    })
    .await;
    let all = local_drafts(&h, &id).await;
    let local = all
        .iter()
        .find(|x| x.subject == "Zq Both, local version")
        .unwrap();
    let remote = all
        .iter()
        .find(|x| x.subject == "Zq Both, remote version")
        .unwrap();
    assert_eq!(local.id, d.id);
    assert!(local.sync_conflict && remote.sync_conflict);
    // The local version is saved as a separate provider draft.
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    assert_eq!(with_subject(&server, "Zq Both, local version").len(), 1);
    assert_eq!(with_subject(&server, "Zq Both, remote version").len(), 1);
    // Editing clears the conflict flag.
    let cleared = edit(&h, &d.id, "Zq Both, merged").await;
    assert!(!cleared.sync_conflict);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleted_elsewhere_with_unsaved_edits_is_kept_and_saved_again() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Keep me").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    edit(&h, &d.id, "Zq Keep me, edited").await;
    let key = info(&h, &d.id).await.provider_linked_key.unwrap();
    server.expunge(&[key]);
    h.engine.request_sync(&id).await.unwrap();
    h.synced(&id, &server).await;
    settle().await;
    assert!(get(&h, &d.id).await.is_some(), "unsaved edits were dropped");
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    assert_eq!(with_subject(&server, "Zq Keep me, edited").len(), 1);
    h.engine.stop().await;
}

/* ------------------------------------------------------- send and discard */

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_deletes_the_provider_draft_exactly_once() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Send me").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    let deletes = calls(&server, Operation::DeleteDraft);
    let current = get(&h, &d.id).await.unwrap();
    let item = h
        .engine
        .send_draft(
            &d.id,
            SendDraftRequest {
                idempotency_key: op("send-me"),
                expected_revision: current.revision,
                send_at: None,
            },
        )
        .await
        .unwrap();
    // While in the Undo Send window the provider draft stays.
    assert_eq!(with_subject(&server, "Zq Send me").len(), 1);
    h.advance(Duration::from_secs(40), Duration::from_secs(5))
        .await;
    eventually("sent", || async {
        status(&h, &item.id).await == OutboxStatus::Sent
    })
    .await;
    eventually("provider draft deleted", || async {
        with_subject(&server, "Zq Send me").is_empty()
    })
    .await;
    h.engine.request_sync(&id).await.unwrap();
    h.synced(&id, &server).await;
    h.advance(Duration::from_mins(10), Duration::from_mins(1))
        .await;
    assert_eq!(calls(&server, Operation::DeleteDraft), deletes + 1);
    assert!(get(&h, &d.id).await.is_none());
    assert!(
        local_drafts(&h, &id)
            .await
            .iter()
            .all(|x| x.subject != "Zq Send me")
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_uncertain_send_keeps_the_provider_draft_until_decided() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Uncertain").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    linked(&h, &id, &server, &d.id).await;
    server.failures().ambiguous_next_send(1);
    let item = h
        .engine
        .send_draft(
            &d.id,
            SendDraftRequest {
                idempotency_key: op("uncertain"),
                expected_revision: get(&h, &d.id).await.unwrap().revision,
                send_at: None,
            },
        )
        .await
        .unwrap();
    h.advance(Duration::from_secs(40), Duration::from_secs(5))
        .await;
    eventually("sent or unknown", || async {
        matches!(
            status(&h, &item.id).await,
            OutboxStatus::Unknown | OutboxStatus::Sent
        )
    })
    .await;
    // While the outcome is uncertain the provider draft stays (the owner
    // may restore the draft and send it again).
    if status(&h, &item.id).await == OutboxStatus::Unknown {
        h.advance(Duration::from_mins(5), Duration::from_mins(1))
            .await;
        assert_eq!(with_subject(&server, "Zq Uncertain").len(), 1);
        h.engine
            .resolve_outbox_item(&item.id, offtray_contracts::domain::OutboxAction::MarkSent)
            .await
            .unwrap();
    }
    eventually("provider draft deleted once known to be sent", || async {
        status(&h, &item.id).await == OutboxStatus::Sent
            && with_subject(&server, "Zq Uncertain").is_empty()
    })
    .await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discarding_deletes_the_provider_draft() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Discard me").await;
    h.engine
        .add_draft_attachment(
            &d.id,
            DraftAttachmentUpload {
                filename: "notes.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                content: Bytes::from_static(b"synthetic notes"),
            },
        )
        .await
        .unwrap();
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    assert_eq!(with_subject(&server, "Zq Discard me").len(), 1);
    let deletes = calls(&server, Operation::DeleteDraft);
    h.engine.delete_draft(&d.id).await.unwrap();
    eventually("provider draft deleted", || async {
        with_subject(&server, "Zq Discard me").is_empty()
    })
    .await;
    h.engine.request_sync(&id).await.unwrap();
    h.synced(&id, &server).await;
    assert_eq!(calls(&server, Operation::DeleteDraft), deletes + 1);
    assert!(
        local_drafts(&h, &id)
            .await
            .iter()
            .all(|x| x.subject != "Zq Discard me")
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discard_right_after_a_save_leaves_nothing_behind() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = new_draft(&h, &id, "Zq Short lived").await;
    quiet(&h).await;
    synced_draft(&h, &d.id).await;
    // Discarded before sync saw the copy (nothing linked yet).
    h.engine.delete_draft(&d.id).await.unwrap();
    h.engine.request_sync(&id).await.unwrap();
    eventually("nothing left", || async {
        h.engine.request_sync(&id).await.unwrap();
        with_subject(&server, "Zq Short lived").is_empty()
    })
    .await;
    h.synced(&id, &server).await;
    assert!(
        local_drafts(&h, &id)
            .await
            .iter()
            .all(|x| x.subject != "Zq Short lived")
    );
    h.engine.stop().await;
}

/* ------------------------------------------------------------ capability */

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accounts_without_server_drafts_keep_drafts_local() {
    let h = Harness::new().await;
    h.start().await;
    let server = h.factory.server_with(
        "nodrafts",
        DatasetSpec::Empty(offtray_provider_mock::Persona::Work),
        MailboxModel::Folders,
        &[SystemFolder::Drafts],
    );
    let id = h.add_server(server.clone()).await;
    h.synced(&id, &server).await;
    assert!(!h.account(&id).await.capabilities.server_drafts);
    let d = new_draft(&h, &id, "Zq Local only").await;
    assert_eq!(d.sync_state, DraftSyncState::Local);
    edit(&h, &d.id, "Zq Local only, v2").await;
    quiet(&h).await;
    settle().await;
    assert_eq!(calls(&server, Operation::SaveDraft), 0);
    assert_eq!(
        get(&h, &d.id).await.unwrap().sync_state,
        DraftSyncState::Local
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_new_drafts_are_not_saved_at_the_provider() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let d = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::New,
            in_reply_to_message_id: None,
            content: None,
        })
        .await
        .unwrap();
    assert_eq!(d.sync_state, DraftSyncState::Local);
    quiet(&h).await;
    settle().await;
    assert_eq!(calls(&server, Operation::SaveDraft), 0);
    h.engine.delete_draft(&d.id).await.unwrap();
    settle().await;
    assert_eq!(calls(&server, Operation::DeleteDraft), 0);
    h.engine.stop().await;
}
