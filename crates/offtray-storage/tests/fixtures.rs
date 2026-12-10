//! Realistic data from the synthetic fixture packs (`fixtures/`): header
//! threading of the folders model and native threads of the labels model
//! reproduce the generator's threads; raw messages round-trip as blobs.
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

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use common::{at, open_test_store};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind};
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::{
    ProviderIdentity, ProviderMailbox, ProviderMessage, ProviderMessageFlags,
    ProviderMessageHeaders,
};
use offtray_contracts::search::SearchFilter;
use offtray_storage::BlobKind;
use offtray_storage::repos::messages::UpsertOptions;
use serde_json::Value;

fn pack(name: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn b64(s: &str) -> Vec<u8> {
    let val = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64"),
        }
    };
    let bytes: Vec<u8> = s.bytes().filter(|c| *c != b'=').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= val(*c) << (18 - 6 * i);
        }
        let k = chunk.len() - 1;
        for i in 0..k {
            out.push(((n >> (16 - 8 * i)) & 0xff) as u8);
        }
    }
    out
}

fn addrs(v: &Value) -> Vec<EmailAddress> {
    serde_json::from_value(v.clone()).unwrap()
}

fn provider_message(m: &Value, now: i64, model: MailboxModel) -> ProviderMessage {
    let h = &m["headers"];
    let offset = m["offsetMs"].as_i64().unwrap();
    let flags: ProviderMessageFlags = serde_json::from_value(m["flags"].clone()).unwrap();
    let mailbox_keys: Vec<String> = match model {
        MailboxModel::Folders => vec![m["folderKey"].as_str().unwrap().to_owned()],
        MailboxModel::Labels => serde_json::from_value(m["labelKeys"].clone()).unwrap(),
    };
    ProviderMessage {
        key: m["id"].as_str().unwrap().to_owned(),
        thread_key: (model == MailboxModel::Labels)
            .then(|| m["threadKey"].as_str().unwrap().to_owned()),
        mailbox_keys,
        flags,
        received_at: at(now + offset),
        size_bytes: m["sizeBytes"].as_u64().unwrap(),
        headers: ProviderMessageHeaders {
            message_id: h["messageId"].as_str().map(str::to_owned),
            in_reply_to: h["inReplyTo"].as_str().map(str::to_owned),
            references: serde_json::from_value(h["references"].clone()).unwrap(),
            subject: h["subject"].as_str().unwrap_or("").to_owned(),
            date: h["dateOffsetMs"].as_i64().map(|d| at(now + d)),
            from: addrs(&h["from"]),
            to: addrs(&h["to"]),
            cc: addrs(&h["cc"]),
            bcc: addrs(&h["bcc"]),
            reply_to: addrs(&h["replyTo"]),
            ..ProviderMessageHeaders::default()
        },
        snippet: m["snippet"].as_str().map(str::to_owned),
        has_attachments: m["hasAttachments"].as_bool(),
    }
}

async fn load(name: &str, model: MailboxModel) {
    let t = open_test_store().await;
    let p = pack(name);
    let now = p["referenceNow"].as_i64().unwrap();
    let key = if model == MailboxModel::Folders {
        "folders"
    } else {
        "labels"
    };
    let mailboxes: Vec<ProviderMailbox> =
        serde_json::from_value(p["mailboxes"][key].clone()).unwrap();
    let identities: Vec<ProviderIdentity> =
        serde_json::from_value(p["identities"].clone()).unwrap();
    let messages: Vec<ProviderMessage> = p["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| provider_message(m, now, model))
        .collect();
    let expected_threads: HashMap<String, String> = p["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["id"].as_str().unwrap().to_owned(),
                m["threadKey"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let n = messages.len();
    let (account, conv_of) = t
        .w(move |tx| {
            let mut na = common::new_account(ProviderKind::Mock, "demo", model);
            na.email_address = "owner@example.com".into();
            let a = tx.accounts().create(na)?;
            tx.accounts().set_identities(&a.id, &identities)?;
            for mb in &mailboxes {
                tx.mailboxes().upsert(&a.id, mb)?;
            }
            let mut conv_of = HashMap::new();
            for m in &messages {
                let r = tx.messages().upsert(&a.id, m, &UpsertOptions::default())?;
                assert!(
                    r.unknown_mailbox_keys.is_empty(),
                    "{:?}",
                    r.unknown_mailbox_keys
                );
                conv_of.insert(m.key.clone(), r.message_id);
            }
            Ok((a.id, conv_of))
        })
        .await;
    // Map each message to its final conversation (merges may have moved it).
    let ids: Vec<(String, offtray_contracts::ids::MessageId)> = conv_of.into_iter().collect();
    let final_conv: HashMap<String, String> = t
        .r(move |rx| {
            let mut out = HashMap::new();
            for (k, id) in ids {
                out.insert(
                    k,
                    rx.messages()
                        .get(&id, None)?
                        .unwrap()
                        .conversation_id
                        .to_string(),
                );
            }
            Ok(out)
        })
        .await;
    // Every generator thread is exactly one conversation, and vice versa.
    let mut thread_to_conv: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut conv_to_thread: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (k, conv) in &final_conv {
        let th = expected_threads[k].as_str();
        thread_to_conv.entry(th).or_default().insert(conv.as_str());
        conv_to_thread.entry(conv.as_str()).or_default().insert(th);
    }
    let split: Vec<_> = thread_to_conv.iter().filter(|(_, c)| c.len() > 1).collect();
    let merged: Vec<_> = conv_to_thread.iter().filter(|(_, t)| t.len() > 1).collect();
    assert!(
        split.is_empty(),
        "{name}: threads split across conversations: {split:?}"
    );
    assert!(
        merged.is_empty(),
        "{name}: unrelated threads merged: {merged:?}"
    );
    let counts = t.store.view_counts().await.unwrap();
    assert!(counts.accounts[account.as_str()] > 0);
    let all = t
        .store
        .list_conversations(ConversationListQuery {
            view: Some(ViewId::All),
            limit: 200,
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    assert!(!all.items.is_empty());
    use offtray_contracts::validate::Validate;
    for item in &all.items {
        item.validate().unwrap();
    }
    // Correspondents from realistic headers.
    let sugg = t.r(|rx| rx.correspondents().suggest("a", None, 8)).await;
    assert!(sugg.iter().all(|a| a.address != "owner@example.com"));
    // Raw messages round-trip as sealed blobs and attach to their message.
    let raws: Vec<(String, Vec<u8>)> = p["messages"]
        .as_array()
        .unwrap()
        .iter()
        .take(10)
        .map(|m| {
            (
                m["id"].as_str().unwrap().to_owned(),
                b64(m["rawBase64"].as_str().unwrap()),
            )
        })
        .collect();
    for (key, raw) in raws {
        assert!(raw.starts_with(b"From:") || raw.windows(4).any(|w| w == b"\r\n\r\n"));
        let blob = t
            .store
            .put_blob(Some(account.clone()), BlobKind::RawMessage, raw.clone())
            .await
            .unwrap();
        let (a, k, b) = (account.clone(), key.clone(), blob.id.clone());
        t.w(move |tx| {
            let id = tx.messages().id_by_key(&a, &k)?.unwrap();
            tx.messages().set_raw_blob(&id, Some(&b), None)
        })
        .await;
        assert_eq!(t.store.read_blob(&blob.id, 64 << 20).await.unwrap(), raw);
    }
    // A filter-only search walks the realistic store.
    let page = t
        .r(|rx| {
            rx.search().search(
                &SearchFilter {
                    placement: None,
                    ..SearchFilter::default()
                },
                None,
                None,
                100,
            )
        })
        .await;
    assert!(!page.items.is_empty());
    eprintln!(
        "{name} ({key}): {n} messages, {} threads, {} conversations",
        thread_to_conv.len(),
        conv_to_thread.len()
    );
}

#[tokio::test]
async fn demo_personal_folders_model_threads_by_headers() {
    load("demo-personal.json", MailboxModel::Folders).await;
}

#[tokio::test]
async fn demo_work_labels_model_threads_by_provider_key() {
    load("demo-work.json", MailboxModel::Labels).await;
}

#[tokio::test]
async fn demo_work_folders_model_threads_by_headers() {
    load("demo-work.json", MailboxModel::Folders).await;
}
