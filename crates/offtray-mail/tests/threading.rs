//! Conversation assignment over an in-memory model of what the engine does
//! with each decision.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod common;

use std::cell::RefCell;
use std::collections::HashMap;
use std::convert::Infallible;

use offtray_contracts::{AccountId, ConversationId};
use offtray_mail::mime::{MimeLimits, parse_message};
use offtray_mail::threading::{
    ThreadDecision, ThreadLookup, ThreadingInput, ThreadingOptions, ThreadingWarning,
    assign_conversation, native_thread_key, thread_key_belongs_to,
};

fn account(id: &str) -> AccountId {
    AccountId::new(id).unwrap()
}

fn conv(id: &str) -> ConversationId {
    ConversationId::new(id).unwrap()
}

/// Indexes thread keys per account and applies joins, creates and merges.
#[derive(Default)]
struct FakeStore {
    next: RefCell<u32>,
    index: RefCell<HashMap<AccountId, HashMap<String, ConversationId>>>,
    lookups: RefCell<Vec<(AccountId, Vec<String>)>>,
    messages: RefCell<HashMap<String, ConversationId>>,
}

impl ThreadLookup for FakeStore {
    type Error = Infallible;

    fn find_conversations_by_message_ids(
        &self,
        account: &AccountId,
        ids: &[String],
    ) -> Result<Vec<ConversationId>, Infallible> {
        self.lookups
            .borrow_mut()
            .push((account.clone(), ids.to_vec()));
        let index = self.index.borrow();
        let mut out: Vec<ConversationId> = index.get(account).map_or_else(Vec::new, |idx| {
            ids.iter().filter_map(|id| idx.get(id).cloned()).collect()
        });
        out.dedup();
        Ok(out)
    }
}

struct Msg<'a> {
    account: &'a str,
    message_id: Option<&'a str>,
    in_reply_to: Option<&'a str>,
    references: Vec<String>,
    collision: bool,
}

fn msg<'a>(
    message_id: Option<&'a str>,
    in_reply_to: Option<&'a str>,
    references: &[&str],
) -> Msg<'a> {
    Msg {
        account: "acct_a",
        message_id,
        in_reply_to,
        references: references.iter().map(|r| (*r).to_owned()).collect(),
        collision: false,
    }
}

impl FakeStore {
    fn add(&self, name: &str, m: &Msg<'_>) -> ConversationId {
        let account = account(m.account);
        let result = assign_conversation(
            &ThreadingInput {
                account_id: &account,
                message_id: m.message_id,
                in_reply_to: m.in_reply_to,
                references: &m.references,
                message_id_collision: m.collision,
            },
            self,
            ThreadingOptions::default(),
        )
        .unwrap();
        let target = match &result.decision {
            ThreadDecision::Create { .. } => {
                let mut next = self.next.borrow_mut();
                *next += 1;
                conv(&format!("c{:04}", *next))
            }
            ThreadDecision::Join {
                conversation_id, ..
            }
            | ThreadDecision::Merge {
                conversation_id, ..
            } => conversation_id.clone(),
        };
        let mut index = self.index.borrow_mut();
        let idx = index.entry(account).or_default();
        if let ThreadDecision::Merge { merge, .. } = &result.decision {
            for value in idx.values_mut() {
                if merge.contains(value) {
                    *value = target.clone();
                }
            }
            for value in self.messages.borrow_mut().values_mut() {
                if merge.contains(value) {
                    *value = target.clone();
                }
            }
        }
        for key in result.decision.thread_keys() {
            idx.insert(key.clone(), target.clone());
        }
        self.messages
            .borrow_mut()
            .insert(name.to_owned(), target.clone());
        target
    }

    fn conv(&self, name: &str) -> ConversationId {
        self.messages.borrow()[name].clone()
    }
}

fn assign(
    store: &impl ThreadLookup<Error = Infallible>,
    m: &Msg<'_>,
    options: ThreadingOptions,
) -> offtray_mail::threading::ThreadingResult {
    let account = account(m.account);
    assign_conversation(
        &ThreadingInput {
            account_id: &account,
            message_id: m.message_id,
            in_reply_to: m.in_reply_to,
            references: &m.references,
            message_id_collision: m.collision,
        },
        store,
        options,
    )
    .unwrap()
}

#[test]
fn creates_then_joins_replies_by_in_reply_to_and_references() {
    let s = FakeStore::default();
    let root = s.add("root", &msg(Some("<root@example.com>"), None, &[]));
    let reply = s.add(
        "reply",
        &msg(
            Some("<r1@example.com>"),
            Some("<root@example.com>"),
            &["<root@example.com>"],
        ),
    );
    let reply2 = s.add(
        "reply2",
        &msg(
            Some("<r2@example.com>"),
            None,
            &["<root@example.com> <r1@example.com>"],
        ),
    );
    assert_eq!(reply, root);
    assert_eq!(reply2, root);
}

#[test]
fn never_threads_by_subject_alone() {
    let s = FakeStore::default();
    let a = s.add("a", &msg(Some("<a@example.com>"), None, &[]));
    let b = s.add("b", &msg(Some("<b@example.com>"), None, &[]));
    assert_ne!(a, b);
}

#[test]
fn merges_conversations_when_a_late_parent_links_them() {
    let s = FakeStore::default();
    s.add(
        "child",
        &msg(
            Some("<child@example.com>"),
            Some("<parent@example.com>"),
            &["<parent@example.com>"],
        ),
    );
    s.add("root", &msg(Some("<root@example.com>"), None, &[]));
    assert_ne!(s.conv("child"), s.conv("root"));
    let parent = s.add(
        "parent",
        &msg(
            Some("<parent@example.com>"),
            Some("<root@example.com>"),
            &["<root@example.com>"],
        ),
    );
    assert_eq!(s.conv("child"), parent);
    assert_eq!(s.conv("root"), parent);
}

struct Fixed(Vec<ConversationId>);

impl ThreadLookup for Fixed {
    type Error = Infallible;

    fn find_conversations_by_message_ids(
        &self,
        _: &AccountId,
        _: &[String],
    ) -> Result<Vec<ConversationId>, Infallible> {
        Ok(self.0.clone())
    }
}

#[test]
fn reports_a_merge_with_a_deterministic_surviving_conversation() {
    let r = assign(
        &Fixed(vec![conv("c9"), conv("c2"), conv("c5")]),
        &msg(Some("<x@example.com>"), Some("<p@example.com>"), &[]),
        ThreadingOptions::default(),
    );
    assert_eq!(
        r.decision,
        ThreadDecision::Merge {
            conversation_id: conv("c2"),
            merge: vec![conv("c5"), conv("c9")],
            thread_keys: vec!["<x@example.com>".to_owned(), "<p@example.com>".to_owned()],
        }
    );
}

#[test]
fn never_threads_across_accounts() {
    let s = FakeStore::default();
    let a = s.add("a", &msg(Some("<shared@example.com>"), None, &[]));
    let mut other = msg(
        Some("<reply@example.com>"),
        Some("<shared@example.com>"),
        &["<shared@example.com>"],
    );
    other.account = "acct_b";
    let b = s.add("b", &other);
    assert_ne!(a, b);
    assert_eq!(s.lookups.borrow().last().unwrap().0, account("acct_b"));
}

#[test]
fn handles_absent_message_ids() {
    let s = FakeStore::default();
    let lone1 = s.add("lone1", &msg(None, None, &[]));
    let lone2 = s.add("lone2", &msg(None, None, &[]));
    assert_ne!(lone1, lone2);
    let root = s.add("root", &msg(Some("<root@example.com>"), None, &[]));
    let anon = s.add(
        "anon",
        &msg(Some("garbage-without-at"), Some("<root@example.com>"), &[]),
    );
    assert_eq!(anon, root);
    let r = assign(&s, &msg(None, None, &[]), ThreadingOptions::default());
    assert!(r.warnings.contains(&ThreadingWarning::NoMessageId));
    assert_eq!(
        r.decision,
        ThreadDecision::Create {
            thread_keys: Vec::new()
        }
    );
}

#[test]
fn a_colliding_message_id_cannot_pull_a_message_into_another_conversation() {
    let s = FakeStore::default();
    let original = s.add("original", &msg(Some("<dup@example.com>"), None, &[]));
    let other = s.add("other", &msg(Some("<other@example.com>"), None, &[]));
    let mut imposter = msg(Some("<dup@example.com>"), Some("<other@example.com>"), &[]);
    imposter.collision = true;
    assert_eq!(s.add("imposter", &imposter), other);
    assert_eq!(s.conv("original"), original);
    assert_ne!(original, other);
    let mut lone = msg(Some("<dup@example.com>"), None, &[]);
    lone.collision = true;
    let r = assign(&s, &lone, ThreadingOptions::default());
    assert_eq!(
        r.decision,
        ThreadDecision::Create {
            thread_keys: Vec::new()
        }
    );
    assert!(r.warnings.contains(&ThreadingWarning::MessageIdCollision));
}

#[test]
fn copies_of_the_same_message_stay_together() {
    let s = FakeStore::default();
    let inbox = s.add("inbox-copy", &msg(Some("<m@example.com>"), None, &[]));
    let archive = s.add("archive-copy", &msg(Some("<m@example.com>"), None, &[]));
    assert_eq!(archive, inbox);
}

#[test]
fn ignores_self_references_and_terminates_on_reference_loops() {
    let s = FakeStore::default();
    let r = assign(
        &s,
        &msg(
            Some("<self@example.com>"),
            Some("<self@example.com>"),
            &["<self@example.com> <self@example.com>"],
        ),
        ThreadingOptions::default(),
    );
    assert_eq!(
        r.decision,
        ThreadDecision::Create {
            thread_keys: vec!["<self@example.com>".to_owned()]
        }
    );
    assert!(r.warnings.contains(&ThreadingWarning::SelfReference));
    s.add(
        "a",
        &msg(
            Some("<a@example.com>"),
            Some("<b@example.com>"),
            &["<b@example.com>"],
        ),
    );
    s.add(
        "b",
        &msg(
            Some("<b@example.com>"),
            Some("<a@example.com>"),
            &["<a@example.com>"],
        ),
    );
    assert_eq!(s.conv("a"), s.conv("b"));
}

#[test]
fn bounds_very_long_references() {
    let s = FakeStore::default();
    let refs: Vec<String> = (0..10_000).map(|i| format!("<r{i}@example.com>")).collect();
    let options = ThreadingOptions {
        max_references: 20,
        ..ThreadingOptions::default()
    };
    let joined = refs.join(" ");
    let r = assign(
        &s,
        &msg(Some("<x@example.com>"), None, &[joined.as_str()]),
        options,
    );
    let keys = r.decision.thread_keys();
    assert!(keys.len() <= 22);
    assert!(keys.contains(&"<r0@example.com>".to_owned()));
    assert!(keys.contains(&"<r9999@example.com>".to_owned()));
    assert!(r.warnings.contains(&ThreadingWarning::ReferencesTruncated));
    let many = Msg {
        account: "acct_a",
        message_id: Some("<y@example.com>"),
        in_reply_to: None,
        references: refs,
        collision: false,
    };
    assert!(assign(&s, &many, options).decision.thread_keys().len() <= 22);
}

struct Hub;

impl ThreadLookup for Hub {
    type Error = Infallible;

    fn find_conversations_by_message_ids(
        &self,
        _: &AccountId,
        ids: &[String],
    ) -> Result<Vec<ConversationId>, Infallible> {
        if ids == ["<parent@example.com>"] {
            Ok(vec![conv("c-parent")])
        } else {
            Ok((0..20).map(|i| conv(&format!("c{i}"))).collect())
        }
    }
}

#[test]
fn refuses_to_merge_more_than_max_merge_conversations_through_a_hub_id() {
    let r = assign(
        &Hub,
        &msg(
            Some("<x@example.com>"),
            Some("<parent@example.com>"),
            &["<common@localhost.example>"],
        ),
        ThreadingOptions {
            max_merge: 4,
            ..ThreadingOptions::default()
        },
    );
    assert!(r.warnings.contains(&ThreadingWarning::MergeLimit));
    assert_eq!(
        r.decision,
        ThreadDecision::Join {
            conversation_id: conv("c-parent"),
            thread_keys: vec![
                "<x@example.com>".to_owned(),
                "<parent@example.com>".to_owned()
            ],
        }
    );
}

#[derive(Debug, PartialEq, Eq)]
struct StorageDown;

struct Failing;

impl ThreadLookup for Failing {
    type Error = StorageDown;

    fn find_conversations_by_message_ids(
        &self,
        _: &AccountId,
        _: &[String],
    ) -> Result<Vec<ConversationId>, StorageDown> {
        Err(StorageDown)
    }
}

#[test]
fn propagates_lookup_errors() {
    let acct = account("acct_a");
    let refs: Vec<String> = Vec::new();
    let input = ThreadingInput {
        account_id: &acct,
        message_id: Some("<x@example.com>"),
        in_reply_to: None,
        references: &refs,
        message_id_collision: false,
    };
    assert_eq!(
        assign_conversation(&input, &Failing, ThreadingOptions::default()).unwrap_err(),
        StorageDown
    );
}

#[test]
fn threads_the_edge_fixtures_safely() {
    let pack = common::load_fixture("edge.json");
    let s = FakeStore::default();
    for message in pack["messages"].as_array().unwrap() {
        let id = message["id"].as_str().unwrap();
        let raw = common::decode_raw(message);
        let Ok(parsed) = parse_message(&raw, &MimeLimits::default()) else {
            continue;
        };
        let h = &parsed.headers;
        let refs = h.references.clone();
        let mut m = msg(h.message_id.as_deref(), h.in_reply_to.as_deref(), &[]);
        m.references = refs;
        // The engine knows the second duplicate is a different message.
        m.collision = id == "edge-duplicate-message-id-b";
        s.add(id, &m);
    }
    assert_ne!(
        s.conv("edge-duplicate-message-id-a"),
        s.conv("edge-duplicate-message-id-b")
    );
    assert_eq!(
        s.conv("edge-reference-loop-a"),
        s.conv("edge-reference-loop-b")
    );
    assert_ne!(
        s.conv("edge-missing-message-id"),
        s.conv("edge-self-reference")
    );
}

#[test]
fn threads_the_demo_fixtures_like_the_generator_intended() {
    for pack_name in ["demo-personal.json", "demo-work.json"] {
        let pack = common::load_fixture(pack_name);
        let s = FakeStore::default();
        let mut by_thread: HashMap<String, Vec<String>> = HashMap::new();
        for message in pack["messages"].as_array().unwrap() {
            let id = message["id"].as_str().unwrap().to_owned();
            let h = &message["headers"];
            let mut m = msg(h["messageId"].as_str(), h["inReplyTo"].as_str(), &[]);
            m.references = common::strings(&h["references"]);
            s.add(&id, &m);
            by_thread
                .entry(message["threadKey"].as_str().unwrap().to_owned())
                .or_default()
                .push(id);
        }
        // Every intended thread is one conversation, and distinct threads stay apart.
        let mut seen = HashMap::new();
        for (thread, ids) in &by_thread {
            let first = s.conv(&ids[0]);
            for id in ids {
                assert_eq!(s.conv(id), first, "{pack_name} {thread}");
            }
            assert!(
                seen.insert(first, thread.clone()).is_none(),
                "{pack_name} {thread} shares a conversation"
            );
        }
    }
}

#[test]
fn native_thread_keys_are_account_scoped() {
    let a = account("acct_a");
    let b = account("acct_b");
    let ka = native_thread_key(&a, "18c0ffee").unwrap();
    let kb = native_thread_key(&b, "18c0ffee").unwrap();
    assert_ne!(ka, kb);
    assert!(thread_key_belongs_to(&a, &ka));
    assert!(!thread_key_belongs_to(&b, &ka));
    assert_eq!(native_thread_key(&a, ""), None);
    assert_eq!(native_thread_key(&a, &"x".repeat(600)), None);
    assert_eq!(native_thread_key(&a, "a\nb"), None);
    assert_eq!(
        native_thread_key(&a, "x:native:y").as_deref(),
        Some("acct_a:native:x%3Anative%3Ay")
    );
    // A prefix of another account id does not match.
    let ab = account("acct_ab");
    assert!(!thread_key_belongs_to(
        &a,
        &native_thread_key(&ab, "t").unwrap()
    ));
}
