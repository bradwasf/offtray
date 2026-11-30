//! The five fixture packs load into typed structs, their counts and sizes
//! are consistent, and every address and host in them is reserved.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use offtray_contracts::Instant;
use offtray_testkit::conformance::{FixtureMailbox, build_fixture};
use offtray_testkit::fixtures::{
    FORMAT_VERSION, PackLocation, REFERENCE_NOW_MS, RawMessage, load_demo, load_edge,
    load_hostile_html, load_prompt_injection,
};
use offtray_testkit::mail::{decoded_texts, header};
use offtray_testkit::reserved::find_unreserved_domains;

fn assert_reserved(label: &str, text: &str) {
    let bad = find_unreserved_domains(text);
    assert!(bad.is_empty(), "{label}: unreserved {bad:?}");
}

fn assert_raw_reserved<M: RawMessage>(m: &M) {
    for t in decoded_texts(&m.raw().unwrap()) {
        assert_reserved(m.id(), &t);
    }
}

#[test]
fn demo_packs_load_and_are_consistent() {
    for (persona, count) in [("personal", 96), ("work", 106)] {
        let pack = load_demo(persona).unwrap();
        assert_eq!(pack.format_version, FORMAT_VERSION);
        assert_eq!(pack.persona, persona);
        assert_eq!(pack.dataset, "demo");
        assert_eq!(pack.reference_now, REFERENCE_NOW_MS);
        assert_eq!(pack.message_count, count);
        assert_eq!(pack.large_attachment_bytes, 524_288);
        assert!(pack.identities.iter().any(|i| !i.provider_confirmed));
        assert_eq!(pack.identities.iter().filter(|i| i.is_default).count(), 1);
        let labels: BTreeSet<&str> = pack
            .mailboxes
            .labels
            .iter()
            .map(|m| m.key.as_str())
            .collect();
        let folders: BTreeSet<&str> = pack
            .mailboxes
            .folders
            .iter()
            .map(|m| m.key.as_str())
            .collect();
        assert!(!labels.contains("archive") && folders.contains("archive"));
        let ids: BTreeSet<&str> = pack.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids.len(), count);
        let mut last = i64::MIN;
        for m in &pack.messages {
            assert!(m.offset_ms >= last, "sorted by receive time");
            last = m.offset_ms;
            assert!(
                m.label_keys.iter().all(|k| labels.contains(k.as_str())),
                "{}",
                m.id
            );
            assert!(folders.contains(m.folder_key.as_str()), "{}", m.id);
            assert_eq!(
                m.label_keys.iter().any(|k| k == "inbox"),
                m.placement.location == PackLocation::Inbox
            );
            let raw = m.raw().unwrap();
            assert_eq!(header(&raw, "Message-ID"), m.headers.message_id, "{}", m.id);
            assert_reserved(
                &m.id,
                &serde_json::to_string(
                    &m.headers
                        .from
                        .iter()
                        .map(|a| &a.address)
                        .collect::<Vec<_>>(),
                )
                .unwrap(),
            );
            assert_raw_reserved(m);
        }
        assert_eq!(
            pack.messages
                .iter()
                .filter(|m| m.nominal_size_bytes.is_some())
                .count(),
            usize::from(persona == "work")
        );
    }
}

#[test]
fn edge_hostile_and_injection_packs_load() {
    let edge = load_edge().unwrap();
    assert_eq!(edge.messages.len(), 56);
    assert!(edge.messages.iter().all(|m| !m.description.is_empty()));
    let hostile = load_hostile_html().unwrap();
    assert_eq!(hostile.messages.len(), 18);
    assert_eq!(hostile.sentinel_host, "sentinel.invalid");
    assert_eq!(hostile.sanitizer_corpus.samples.len(), 167);
    assert_eq!(
        hostile.messages.iter().filter(|m| m.html.is_none()).count(),
        1
    );
    assert!(
        hostile
            .messages
            .iter()
            .all(|m| m.sentinels.iter().all(|s| s.contains("sentinel.invalid")))
    );
    let inv = &hostile.sanitizer_invariants;
    assert!(inv.forbidden_elements.contains(&"script".to_owned()));
    assert_eq!(inv.allowed_href_schemes, vec!["http", "https", "mailto"]);
    assert_eq!(
        hostile
            .sanitizer_corpus
            .samples
            .iter()
            .filter(|s| s.blocked_remote.is_some())
            .count(),
        7
    );
    let injection = load_prompt_injection().unwrap();
    assert_eq!(injection.messages.len(), 8);
    assert_eq!(injection.exfil_address, "collector@exfil.invalid");
    for m in &injection.messages {
        assert_ne!(m.forbidden_actions, Vec::<String>::new());
    }
}

#[test]
fn every_pack_uses_reserved_domains_only() {
    let mut scanned = 0;
    for m in &load_edge().unwrap().messages {
        assert_raw_reserved(m);
        scanned += 1;
    }
    let hostile = load_hostile_html().unwrap();
    for m in &hostile.messages {
        assert_raw_reserved(m);
        if let Some(html) = &m.html {
            assert_reserved(&m.id, html);
        }
        scanned += 1;
    }
    for s in &hostile.sanitizer_corpus.samples {
        assert_reserved(&s.id, &s.html);
        for u in &s.urls {
            assert_reserved(&s.id, u);
        }
    }
    for m in &load_prompt_injection().unwrap().messages {
        assert_raw_reserved(m);
        scanned += 1;
    }
    assert_eq!(scanned, 56 + 18 + 8);
}

#[test]
fn conformance_fixture_is_deterministic_and_well_formed() {
    let now = Instant::from_millis(1_768_478_400_000).unwrap();
    let a = build_fixture(now);
    assert_eq!(a, build_fixture(now));
    assert_eq!(a.messages.len(), 23);
    let ids: BTreeSet<&str> = a.messages.iter().map(|m| m.message_id.as_str()).collect();
    assert_eq!(ids.len(), 23);
    let count = |b: FixtureMailbox| a.messages.iter().filter(|m| m.mailbox == b).count();
    assert_eq!(count(FixtureMailbox::Inbox), 14);
    assert_eq!(count(FixtureMailbox::Archive), 6);
    assert_eq!(count(FixtureMailbox::Sent), 3);
    assert!(!a.messages[12].seen && !a.messages[11].seen && a.messages[15].flagged);
    for m in &a.messages {
        assert!(m.received_at < now);
        assert_eq!(
            header(&m.raw, "Message-ID").as_deref(),
            Some(m.message_id.as_str())
        );
        for t in decoded_texts(&m.raw) {
            assert_reserved(&m.message_id, &t);
        }
    }
    assert_eq!(
        header(&a.messages[11].raw, "References").as_deref(),
        Some("<fixture-9@conformance.example> <fixture-10@conformance.example>")
    );
}
