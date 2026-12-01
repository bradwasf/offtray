//! Conversation assignment: folder copies of one message, Message-ID
//! collisions, out-of-order replies, account isolation.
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

use common::*;
use offtray_contracts::api::{ActionType, ViewId};
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{EmailAddress, MailboxRole};
use offtray_contracts::provider::{ProviderIdentity, ProviderMessageFlags};
use offtray_provider_mock::{CustomDataset, DatasetSpec, DeliverOptions, MockMailServer};
use offtray_testkit::mail::{Compose, compose};

fn raw(id: &str, from: &str, to: &str, subject: &str, ms: i64, parent: Option<&str>) -> Vec<u8> {
    let refs: Vec<String> = parent.map_or_else(Vec::new, |p| vec![p.to_owned()]);
    compose(&Compose {
        message_id: id,
        date_ms: ms,
        from: &addr(from),
        to: &[addr(to)],
        subject,
        text: "Synthetic body.",
        in_reply_to: parent,
        references: &refs,
    })
}

async fn conv_of(
    h: &Harness,
    account: &offtray_contracts::ids::AccountId,
    key: &str,
) -> offtray_contracts::ids::ConversationId {
    let m = h.message_by_key(account, key).await.unwrap();
    h.state(&m).await.unwrap().conversation_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folder_copies_of_one_message_show_once() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let owner = server.owner().address;
    // Mail to oneself: the Inbox copy and the Sent copy share every header.
    let bytes = raw(
        "<self-note-1@quillmere.example>",
        &owner,
        &owner,
        "Note to self",
        T0.as_millis(),
        None,
    );
    let inbox_key = server
        .deliver(bytes.clone().into(), &DeliverOptions::default())
        .unwrap();
    let sent = server.role_key(MailboxRole::Sent).unwrap();
    let sent_key = server
        .append(
            bytes.into(),
            &sent,
            ProviderMessageFlags {
                seen: true,
                ..ProviderMessageFlags::default()
            },
        )
        .unwrap();
    h.synced(&id, &server).await;
    let conv = conv_of(&h, &id, &inbox_key).await;
    assert_eq!(conv_of(&h, &id, &sent_key).await, conv);
    let summary = h.conversation(&conv).await.unwrap();
    assert_eq!(summary.message_count, 1, "one logical message");
    assert_eq!(summary.unread_count, 1);
    let mut roles = summary.roles.clone();
    roles.sort_by_key(|r| format!("{r:?}"));
    assert!(roles.contains(&MailboxRole::Inbox) && roles.contains(&MailboxRole::Sent));
    let c = conv.clone();
    let detail = h
        .store
        .read(move |rx| rx.conversations().detail(&c, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.messages.len(), 1);
    assert_eq!(detail.messages[0].mailbox_ids.len(), 2);
    // Actions still address each copy at the provider.
    h.action(ActionType::MarkRead, std::slice::from_ref(&conv))
        .await;
    h.mutations_settled(&id).await;
    h.synced(&id, &server).await;
    assert!(server.message(&inbox_key).unwrap().flags.seen);
    // The Inbox copy goes away: the Sent copy carries on alone.
    server.expunge(&[inbox_key]);
    h.synced(&id, &server).await;
    let summary = h.conversation(&conv).await.unwrap();
    assert_eq!(summary.message_count, 1);
    assert_eq!(summary.roles, vec![MailboxRole::Sent]);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reused_message_id_does_not_join_or_merge_conversations() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let owner = server.owner().address;
    let original = server
        .deliver(
            raw(
                "<shared-id@example.org>",
                "alice@example.org",
                &owner,
                "Budget",
                T0.as_millis() - 60_000,
                None,
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    let reply = server
        .deliver(
            raw(
                "<reply-1@example.org>",
                "bob@example.org",
                &owner,
                "Re: Budget",
                T0.as_millis() - 30_000,
                Some("<shared-id@example.org>"),
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    h.synced(&id, &server).await;
    let budget = conv_of(&h, &id, &original).await;
    assert_eq!(conv_of(&h, &id, &reply).await, budget);
    // A different message (other sender, subject, date) reusing the id.
    let forged = server
        .deliver(
            raw(
                "<shared-id@example.org>",
                "mallory@example.net",
                &owner,
                "Unrelated",
                T0.as_millis(),
                None,
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    h.synced(&id, &server).await;
    assert_ne!(
        conv_of(&h, &id, &forged).await,
        budget,
        "joined via a forged Message-ID"
    );
    assert_eq!(h.conversation(&budget).await.unwrap().message_count, 2);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_of_order_replies_merge_when_the_parent_arrives() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let owner = server.owner().address;
    let parent_id = "<root-77@example.org>";
    let a = server
        .deliver(
            raw(
                "<child-a@example.org>",
                "a@example.org",
                &owner,
                "Re: Trip",
                T0.as_millis(),
                Some(parent_id),
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    let b = server
        .deliver(
            raw(
                "<child-b@example.org>",
                "b@example.org",
                &owner,
                "Re: Trip",
                T0.as_millis(),
                Some(parent_id),
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    h.synced(&id, &server).await;
    // Both name the same parent: one conversation even before it arrives.
    assert_eq!(conv_of(&h, &id, &a).await, conv_of(&h, &id, &b).await);
    let root = server
        .deliver(
            raw(
                parent_id,
                "c@example.org",
                &owner,
                "Trip",
                T0.as_millis() - 100_000,
                None,
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    h.synced(&id, &server).await;
    let conv = conv_of(&h, &id, &root).await;
    assert_eq!(conv_of(&h, &id, &a).await, conv);
    assert_eq!(h.conversation(&conv).await.unwrap().message_count, 3);
    h.engine.stop().await;
}

fn custom(owner: &str) -> DatasetSpec {
    DatasetSpec::Custom(Arc::new(CustomDataset {
        owner: EmailAddress {
            name: None,
            address: owner.to_owned(),
        },
        identities: vec![ProviderIdentity {
            key: "id-1".to_owned(),
            name: "Owner".to_owned(),
            address: owner.to_owned(),
            is_default: true,
            provider_confirmed: true,
        }],
        user_mailboxes: Vec::new(),
        messages: Vec::new(),
    }))
}

fn deliver_pair(server: &MockMailServer, owner: &str) -> (String, String) {
    let first = server
        .deliver(
            raw(
                "<cross-1@example.org>",
                "x@example.org",
                owner,
                "Shared",
                T0.as_millis(),
                None,
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    let second = server
        .deliver(
            raw(
                "<cross-2@example.org>",
                "y@example.org",
                owner,
                "Re: Shared",
                T0.as_millis(),
                Some("<cross-1@example.org>"),
            )
            .into(),
            &DeliverOptions::default(),
        )
        .unwrap();
    (first, second)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversations_never_span_accounts() {
    let h = Harness::new().await;
    h.start().await;
    let (a, sa) = h
        .add_account("one", custom("one@example.com"), MailboxModel::Folders)
        .await;
    let (b, sb) = h
        .add_account("two", custom("two@example.com"), MailboxModel::Folders)
        .await;
    let (a1, a2) = deliver_pair(&sa, "one@example.com");
    let (b1, b2) = deliver_pair(&sb, "two@example.com");
    h.synced(&a, &sa).await;
    h.synced(&b, &sb).await;
    let ca = conv_of(&h, &a, &a1).await;
    let cb = conv_of(&h, &b, &b1).await;
    assert_eq!(conv_of(&h, &a, &a2).await, ca);
    assert_eq!(conv_of(&h, &b, &b2).await, cb);
    assert_ne!(ca, cb);
    assert_eq!(h.conversations(ViewId::Inbox, Some(&a)).await.len(), 1);
    assert_eq!(h.conversations(ViewId::Inbox, None).await.len(), 2);
    h.engine.stop().await;
}
