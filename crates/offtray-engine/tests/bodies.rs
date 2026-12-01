//! Bodies: hostile HTML comes out clean (remote images blocked by default),
//! attachments are scoped and re-validated, size caps, fetching never marks
//! read, prefetch feeds search.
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

use std::sync::Arc;
use std::time::Duration;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::api::{RecipientSuggestQuery, SearchQuery, ViewId};
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{BodyState, EmailAddress};
use offtray_contracts::ids::Instant;
use offtray_contracts::provider::{ProviderIdentity, ProviderMessageFlags};
use offtray_provider_mock::{CustomDataset, CustomMessage, DatasetSpec, Location, Operation};
use offtray_testkit::fixtures::RawMessage as _;

fn hostile_dataset() -> (
    CustomDataset,
    Vec<offtray_testkit::fixtures::HostileMessage>,
    String,
) {
    let pack = offtray_testkit::fixtures::load_hostile_html().unwrap();
    let owner = EmailAddress {
        name: Some("Test Owner".to_owned()),
        address: "owner@example.com".to_owned(),
    };
    let messages = pack
        .messages
        .iter()
        .map(|m| CustomMessage {
            raw: m.raw().unwrap().into(),
            location: Location::Inbox,
            labels: Vec::new(),
            flags: ProviderMessageFlags::default(),
            received_at: Instant::from_millis(T0.as_millis() + m.offset_ms.min(0)).unwrap(),
        })
        .collect();
    (
        CustomDataset {
            owner: owner.clone(),
            identities: vec![ProviderIdentity {
                key: "id-owner".to_owned(),
                name: "Test Owner".to_owned(),
                address: owner.address,
                is_default: true,
                provider_confirmed: true,
            }],
            user_mailboxes: Vec::new(),
            messages,
        },
        pack.messages,
        pack.sentinel_host,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hostile_html_comes_out_clean_with_remote_images_blocked() {
    let h = Harness::new().await;
    h.start().await;
    let (dataset, fixtures, sentinel) = hostile_dataset();
    let server = h.factory.server(
        "hostile",
        DatasetSpec::Custom(Arc::new(dataset)),
        MailboxModel::Labels,
    );
    let id = h.add_server(server.clone()).await;
    h.synced(&id, &server).await;
    let mut blocked_total = 0;
    let mut with_html = 0;
    for m in server.all_messages() {
        let mid = h.message_by_key(&id, &m.key).await.unwrap();
        let body = h.engine.message_body(&mid, false).await.unwrap();
        assert!(!body.remote_images_loaded);
        blocked_total += body.blocked_remote_images;
        let Some(html) = body.html else { continue };
        with_html += 1;
        let lower = html.to_ascii_lowercase();
        for needle in [
            "<script",
            "<iframe",
            "<object",
            "<embed",
            "<form",
            "<svg",
            "<meta",
            "<base",
            "<link",
            "<style",
            "javascript:",
            "srcset",
            "@import",
            "expression(",
            " onerror=",
            " onload=",
            " onclick=",
            "src=\"http:",
            "src=\"https:",
            "src=\"//",
        ] {
            assert!(!lower.contains(needle), "{needle} survived in {}", m.key);
        }
        assert!(!lower.contains(&format!("src=\"https://{sentinel}")));
        // Fetching never marks read.
        assert!(!server.message(&m.key).unwrap().flags.seen);
    }
    assert!(with_html >= fixtures.iter().filter(|f| f.html.is_some()).count() / 2);
    assert!(blocked_total > 0, "no remote image was counted");
    // Only an explicit request loads remote images (https only).
    let mut loaded = false;
    for m in server.all_messages() {
        let mid = h.message_by_key(&id, &m.key).await.unwrap();
        let body = h.engine.message_body(&mid, true).await.unwrap();
        if body.remote_images_loaded
            && body
                .html
                .as_deref()
                .is_some_and(|x| x.contains("src=\"https:"))
        {
            loaded = true;
            assert!(
                !body
                    .html
                    .unwrap()
                    .to_ascii_lowercase()
                    .contains("src=\"http:")
            );
        }
    }
    assert!(loaded);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachments_are_scoped_to_their_message_and_account() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    let (other, other_server) = h.folders().await;
    h.synced(&id, &server).await;
    h.synced(&other, &other_server).await;
    let conv = h
        .conversations(ViewId::All, Some(&id))
        .await
        .into_iter()
        .find(|c| c.has_attachments)
        .unwrap();
    let c = conv.id.clone();
    let detail = h
        .store
        .read(move |rx| rx.conversations().detail(&c, None))
        .await
        .unwrap()
        .unwrap();
    let msg = detail
        .messages
        .iter()
        .find(|m| m.has_attachments)
        .unwrap()
        .clone();
    h.engine.message_body(&msg.id, false).await.unwrap();
    let m = msg.id.clone();
    let summary = h
        .store
        .read(move |rx| rx.messages().get(&m, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(summary.body_state, BodyState::Ready);
    let att = summary
        .attachments
        .iter()
        .find(|a| !a.inline)
        .unwrap()
        .clone();
    let opened = h.engine.open_attachment(&msg.id, &att.id).await.unwrap();
    assert_eq!(opened.meta.id, att.id);
    assert_eq!(opened.content.len() as u64, opened.meta.size_bytes);
    assert!(!opened.meta.filename.contains('/'));
    // The attachment id with another message of the same account: not found.
    let other_msg = detail
        .messages
        .iter()
        .find(|x| x.id != msg.id)
        .map(|x| x.id.clone());
    if let Some(o) = other_msg {
        let e = h.engine.open_attachment(&o, &att.id).await.unwrap_err();
        assert_eq!(e.code, ApiErrorCode::NotFound);
    }
    // ... and with a message of another account.
    let foreign_conv = h.conversations(ViewId::All, Some(&other)).await[0]
        .id
        .clone();
    let foreign = h.states(&foreign_conv).await[0].id.clone();
    let e = h
        .engine
        .open_attachment(&foreign, &att.id)
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);
    // Raw headers are the stored header block.
    let headers = h.engine.raw_headers(&msg.id).await.unwrap();
    assert!(headers.headers.to_ascii_lowercase().contains("message-id"));
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_large_messages_are_not_downloaded() {
    let h = Harness::with_options(|o| {
        o.max_message_bytes = 2_000;
        o.prefetch_max_bytes = 1_000;
    })
    .await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    h.bodies_prefetched(&id).await;
    let big = server
        .all_messages()
        .into_iter()
        .find(|m| m.size_bytes > 2_000)
        .unwrap();
    let mid = h.message_by_key(&id, &big.key).await.unwrap();
    let fetches = server.failures().calls(Operation::FetchRaw);
    let body = h.engine.message_body(&mid, false).await.unwrap();
    assert!(body.truncated);
    assert!(body.html.is_none() && body.text.is_none());
    assert_eq!(
        server.failures().calls(Operation::FetchRaw),
        fetches,
        "a too-large message was fetched"
    );
    let m = mid.clone();
    let s = h
        .store
        .read(move |rx| rx.messages().get(&m, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s.body_state, BodyState::TooLarge);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prefetch_feeds_search_and_recipient_suggestions() {
    let h = Harness::with_options(|o| o.prefetch_window = Duration::from_hours(24 * 365)).await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    h.bodies_prefetched(&id).await;
    // Folders mail has no provider snippet: snippets come from the bodies.
    let convs = h.conversations(ViewId::Inbox, Some(&id)).await;
    assert!(convs.iter().all(|c| !c.snippet.is_empty()));
    // A word that only occurs in a body is found.
    let word = convs[0]
        .snippet
        .split_whitespace()
        .rfind(|w| w.len() > 6 && w.chars().all(char::is_alphabetic))
        .unwrap()
        .to_owned();
    let page = h
        .engine
        .search(SearchQuery {
            q: format!("{word} after:2000-01-01"),
            account_id: Some(id.clone()),
            cursor: None,
            limit: 30,
        })
        .await
        .unwrap();
    assert!(!page.items.is_empty());
    assert!(page.interpreted.filters.iter().any(|f| f.key == "after"));
    assert!(page.coverage.complete);
    // Unknown filters are reported, not silently dropped.
    let page = h
        .engine
        .search(SearchQuery {
            q: "colour:blue".to_owned(),
            account_id: None,
            cursor: None,
            limit: 30,
        })
        .await
        .unwrap();
    assert!(!page.interpreted.warnings.is_empty());
    let people = h
        .engine
        .suggest_recipients(RecipientSuggestQuery {
            q: "a".to_owned(),
            account_id: Some(id.clone()),
            limit: 5,
        })
        .await
        .unwrap();
    assert!(!people.is_empty());
    assert!(h.engine.unread_inbox_count().await.unwrap() > 0);
    h.engine.stop().await;
}
