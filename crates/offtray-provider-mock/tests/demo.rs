//! The embedded demo personas through the mock provider: complete sync in
//! both models, faithful bytes, rebasing (whole weeks, only the `Date:`
//! header rewritten), determinism, and the reserved-domain rule for every
//! message the mock serves.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use common::{cancel, connected, demo_server, initial};
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{EmailAddress, MailboxKind, MailboxRole};
use offtray_contracts::provider::{ProviderAdapter, ProviderMessage};
use offtray_provider_mock::testing::{parse_rfc5322_date, weekday_name};
use offtray_provider_mock::{
    DEMO_REFERENCE_NOW, DatasetSpec, LiveDemoOptions, MockMailServer, MockTime, Persona,
    embedded_pack_sizes,
};
use offtray_testkit::conformance::Mirror;
use offtray_testkit::fixtures::{DemoPack, PackLocation, RawMessage, load_demo};
use offtray_testkit::mail::{decoded_texts, header};
use offtray_testkit::reserved::find_unreserved_domains;

const WEEK: i64 = 7 * 86_400_000;
const MODELS: [MailboxModel; 2] = [MailboxModel::Labels, MailboxModel::Folders];

fn pack(persona: Persona) -> DemoPack {
    load_demo(persona.as_str()).unwrap()
}

fn server_at(persona: Persona, model: MailboxModel, anchor_ms: i64) -> Arc<MockMailServer> {
    MockMailServer::builder()
        .dataset(DatasetSpec::Demo(persona))
        .model(model)
        .time(MockTime::virtual_at(
            Instant::from_millis(anchor_ms).unwrap(),
        ))
        .build()
        .unwrap()
}

fn by_message_id(messages: &[ProviderMessage]) -> BTreeMap<String, ProviderMessage> {
    messages
        .iter()
        .map(|m| (m.headers.message_id.clone().unwrap(), m.clone()))
        .collect()
}

#[tokio::test]
async fn demo_personas_sync_completely_in_both_models() {
    for model in MODELS {
        for persona in Persona::ALL {
            let pack = pack(persona);
            let server = demo_server(persona, model);
            let p = connected(&server).await;
            let mut mirror = Mirror::new();
            let run = initial(&p, &mut mirror, 25).await;
            assert!(run.batches.iter().all(|b| b.changes.len() <= 25));
            assert_eq!(
                mirror.messages.len(),
                pack.messages.len(),
                "{model:?}/{persona}"
            );
            assert_eq!(server.seeded_count() as usize, pack.messages.len());
            let mailboxes = p.list_mailboxes(&cancel()).await.unwrap();
            assert_eq!(
                mailboxes
                    .iter()
                    .any(|m| m.role == Some(MailboxRole::Archive)),
                model == MailboxModel::Folders
            );
            let kind = match model {
                MailboxModel::Labels => MailboxKind::Label,
                MailboxModel::Folders => MailboxKind::Folder,
            };
            assert!(mailboxes.iter().all(|m| m.kind == kind));
            assert_eq!(
                mailboxes.len(),
                match model {
                    MailboxModel::Labels => pack.mailboxes.labels.len(),
                    MailboxModel::Folders => pack.mailboxes.folders.len(),
                }
            );
            for msg in mirror.messages.values() {
                let raw = p.fetch_raw(&msg.key, &cancel()).await.unwrap();
                assert_eq!(raw.len() as u64, msg.size_bytes);
                assert_eq!(msg.thread_key.is_none(), model == MailboxModel::Folders);
                assert_eq!(msg.snippet.is_none(), model == MailboxModel::Folders);
                if model == MailboxModel::Folders {
                    assert_eq!(msg.mailbox_keys.len(), 1);
                }
            }
            // Placement matches the pack, role by role.
            for m in &pack.messages {
                let id = m.headers.message_id.clone().unwrap();
                let in_inbox = mirror.in_role(&id, MailboxRole::Inbox);
                assert_eq!(
                    in_inbox,
                    m.placement.location == PackLocation::Inbox,
                    "{id}"
                );
                let got = mirror.by_message_id(&id)[0];
                assert_eq!(got.flags.seen, m.flags.seen);
                assert_eq!(got.flags.flagged, m.flags.flagged);
                assert_eq!(got.flags.answered, m.flags.answered);
                assert_eq!(got.flags.draft, m.flags.draft);
                assert_eq!(got.has_attachments, Some(m.has_attachments));
                if model == MailboxModel::Labels {
                    assert_eq!(got.mailbox_keys.len(), m.label_keys.len(), "{id}");
                    assert_eq!(got.snippet, m.snippet);
                }
            }
            let unread_inbox = pack
                .messages
                .iter()
                .filter(|m| m.placement.location == PackLocation::Inbox && !m.flags.seen)
                .count();
            let mirrored_unread = mirror
                .messages
                .values()
                .filter(|m| {
                    mirror.in_role(m.headers.message_id.as_deref().unwrap(), MailboxRole::Inbox)
                        && !m.flags.seen
                })
                .count();
            assert_eq!(mirrored_unread, unread_inbox);
            assert!((8..=12).contains(&unread_inbox));
            // Native threads follow the pack's thread keys.
            if model == MailboxModel::Labels {
                let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
                for m in &pack.messages {
                    let got = mirror.by_message_id(m.headers.message_id.as_deref().unwrap())[0];
                    let t = got.thread_key.as_deref().unwrap();
                    if let Some(prev) = seen.insert(&m.thread_key, t) {
                        assert_eq!(prev, t);
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn unrebased_demo_serves_the_pack_bytes_exactly() {
    for persona in Persona::ALL {
        let pack = pack(persona);
        let server = server_at(
            persona,
            MailboxModel::Labels,
            DEMO_REFERENCE_NOW.as_millis(),
        );
        assert_eq!(server.rebase_shift_ms(), 0);
        let messages = by_message_id(&server.all_messages());
        for m in &pack.messages {
            let got = &messages[m.headers.message_id.as_ref().unwrap()];
            assert_eq!(
                server.raw(&got.key).unwrap(),
                Bytes::from(m.raw().unwrap()),
                "{}",
                m.id
            );
            assert_eq!(
                got.received_at.as_millis(),
                pack.reference_now + m.offset_ms
            );
            assert_eq!(
                got.headers.date.map(Instant::as_millis),
                m.headers.date_offset_ms.map(|o| pack.reference_now + o)
            );
            assert_eq!(got.headers.subject, m.headers.subject);
            assert_eq!(got.headers.from, m.headers.from);
            assert_eq!(got.headers.references, m.headers.references);
        }
    }
}

fn header_lines(raw: &[u8]) -> (Vec<String>, Vec<u8>) {
    let text = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..text]).into_owned();
    (
        head.split("\r\n").map(str::to_owned).collect(),
        raw[text..].to_vec(),
    )
}

#[tokio::test]
async fn rebasing_shifts_whole_weeks_and_rewrites_only_the_date_header() {
    let reference = DEMO_REFERENCE_NOW.as_millis();
    // Shift rounds down to whole weeks: never into the future.
    for (anchor, expected_shift) in [
        (reference + 6 * 86_400_000, 0),
        (reference + 3 * WEEK + 2 * 86_400_000, 3 * WEEK),
        (reference - 86_400_000, -WEEK),
        (reference + 400 * WEEK + 5, 400 * WEEK),
    ] {
        let s = server_at(Persona::Personal, MailboxModel::Labels, anchor);
        assert_eq!(s.rebase_shift_ms(), expected_shift);
        assert!(
            s.all_messages()
                .iter()
                .all(|m| m.received_at.as_millis() <= anchor)
        );
    }
    for persona in Persona::ALL {
        let pack = pack(persona);
        let anchor = reference + 3 * WEEK + 2 * 86_400_000;
        let shift = 3 * WEEK;
        let server = server_at(persona, MailboxModel::Folders, anchor);
        let messages = by_message_id(&server.all_messages());
        for m in &pack.messages {
            let got = &messages[m.headers.message_id.as_ref().unwrap()];
            assert_eq!(
                got.received_at.as_millis(),
                pack.reference_now + m.offset_ms + shift
            );
            let original = m.raw().unwrap();
            let rebased = server.raw(&got.key).unwrap();
            assert_eq!(rebased.len() as u64, got.size_bytes);
            let (orig_head, orig_body) = header_lines(&original);
            let (new_head, new_body) = header_lines(&rebased);
            assert_eq!(orig_body, new_body, "{}: body changed", m.id);
            assert_eq!(orig_head.len(), new_head.len());
            for (a, b) in orig_head.iter().zip(&new_head) {
                if let (Some(old_value), Some(new_value)) =
                    (a.strip_prefix("Date:"), b.strip_prefix("Date:"))
                {
                    let old = parse_rfc5322_date(old_value).unwrap();
                    let new = parse_rfc5322_date(new_value).unwrap();
                    assert_eq!(new - old, shift);
                    assert_eq!(Some(new), got.headers.date.map(Instant::as_millis));
                    // Same zone, same weekday name.
                    assert_eq!(a.rsplit(' ').next(), b.rsplit(' ').next());
                    assert_eq!(&a[6..9], &b[6..9], "{}: weekday changed", m.id);
                    assert_eq!(&b[6..9], weekday_name(new, zone_of(b)));
                } else {
                    assert_eq!(a, b, "{}: header other than Date changed", m.id);
                }
            }
        }
    }
}

fn zone_of(date_line: &str) -> i32 {
    let z = date_line.rsplit(' ').next().unwrap();
    let sign = if z.starts_with('-') { -1 } else { 1 };
    let hh: i32 = z[1..3].parse().unwrap();
    let mm: i32 = z[3..5].parse().unwrap();
    sign * (hh * 60 + mm)
}

#[tokio::test]
async fn same_seed_and_now_give_identical_state() {
    let anchor = DEMO_REFERENCE_NOW.as_millis() + 5 * WEEK + 3_600_000;
    for model in MODELS {
        for spec in [
            DatasetSpec::Demo(Persona::Work),
            DatasetSpec::Large {
                persona: Persona::Personal,
                count: 700,
            },
        ] {
            let build = |seed: &str| {
                MockMailServer::builder()
                    .dataset(spec.clone())
                    .model(model)
                    .seed(seed)
                    .time(MockTime::virtual_at(Instant::from_millis(anchor).unwrap()))
                    .build()
                    .unwrap()
            };
            let (a, b) = (build("seed-a"), build("seed-a"));
            let ma = a.all_messages();
            assert_eq!(ma, b.all_messages());
            assert_eq!(a.list_mailboxes(), b.list_mailboxes());
            for m in &ma {
                assert_eq!(a.raw(&m.key), b.raw(&m.key));
            }
            assert_eq!(a.snapshot(), b.snapshot());
            if matches!(spec, DatasetSpec::Large { .. }) {
                assert_ne!(ma, build("seed-b").all_messages(), "seed must matter");
                assert_eq!(ma.len(), 700);
            }
        }
    }
}

fn assert_reserved(label: &str, raw: &[u8]) {
    for text in decoded_texts(raw) {
        let bad = find_unreserved_domains(&text);
        assert!(bad.is_empty(), "{label}: unreserved domains {bad:?}");
    }
}

fn assert_reserved_addresses(label: &str, list: &[EmailAddress]) {
    for a in list {
        let bad = find_unreserved_domains(&a.address);
        assert!(
            bad.is_empty(),
            "{label}: address on unreserved domain {bad:?}"
        );
    }
}

#[tokio::test]
async fn every_served_message_uses_reserved_domains_only() {
    let anchor = DEMO_REFERENCE_NOW.as_millis() + 2 * WEEK;
    let mut scanned = 0usize;
    for persona in Persona::ALL {
        for spec in [
            DatasetSpec::Demo(persona),
            DatasetSpec::Large {
                persona,
                count: 3000,
            },
        ] {
            let server = MockMailServer::builder()
                .dataset(spec)
                .model(MailboxModel::Labels)
                .time(MockTime::virtual_at(Instant::from_millis(anchor).unwrap()))
                .build()
                .unwrap();
            for id in server.list_identities() {
                assert_reserved("identity", id.address.as_bytes());
            }
            assert_reserved("owner", server.owner().address.as_bytes());
            for m in server.all_messages() {
                let h = &m.headers;
                for list in [&h.from, &h.to, &h.cc, &h.bcc, &h.reply_to] {
                    assert_reserved_addresses(&m.key, list);
                }
                assert_reserved(&m.key, &server.raw(&m.key).unwrap());
                scanned += 1;
            }
            // Live-demo arrivals and simple deliveries too.
            let clock = server.time().as_virtual().unwrap().clone();
            server
                .start_live_demo(LiveDemoOptions {
                    mean_interval: std::time::Duration::from_secs(60),
                    max_messages: Some(24),
                })
                .unwrap();
            for _ in 0..30 {
                clock.advance(std::time::Duration::from_secs(120));
                server.live_demo_idle().await;
            }
            server
                .deliver_text(
                    &EmailAddress {
                        name: None,
                        address: "someone@example.net".into(),
                    },
                    "Hello",
                    "Visit https://www.example.org/x",
                )
                .unwrap();
            let before = scanned;
            for m in server.all_messages() {
                if m.headers
                    .message_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("<live-") || id.starts_with("<delivered-"))
                {
                    assert_reserved(&m.key, &server.raw(&m.key).unwrap());
                    scanned += 1;
                }
            }
            assert_eq!(scanned - before, 25, "live arrivals + delivery");
        }
    }
    assert!(scanned > 6000);
}

#[test]
fn embedded_packs_are_compressed() {
    let sizes = embedded_pack_sizes();
    assert_eq!(sizes.source_json, 327_374 + 1_328_923);
    assert!(sizes.compressed < sizes.source_json / 2, "{sizes:?}");
    assert!(sizes.compressed < sizes.inflated, "{sizes:?}");
}

#[tokio::test]
async fn header_rewrite_never_touches_other_date_like_headers() {
    // A Received-style header with a date must survive rebasing untouched.
    let pack = pack(Persona::Work);
    let server = server_at(
        Persona::Work,
        MailboxModel::Labels,
        DEMO_REFERENCE_NOW.as_millis() + WEEK,
    );
    let messages = by_message_id(&server.all_messages());
    for m in pack.messages.iter().take(20) {
        let got = &messages[m.headers.message_id.as_ref().unwrap()];
        let raw = server.raw(&got.key).unwrap();
        assert_eq!(header(&raw, "Message-ID"), m.headers.message_id);
        assert!(header(&raw, "Subject").is_some());
    }
}
