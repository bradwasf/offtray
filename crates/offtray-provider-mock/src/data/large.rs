//! The `large` dataset: up to 100 000 cheap messages derived on demand from
//! the seed and the index. Nothing is stored per message; every accessor
//! recomputes what it needs, so a full sync uses constant memory.

use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::{ProviderMessageFlags, ProviderMessageHeaders};

use super::Location;
use crate::mime::{SimpleMessage, compose, make_snippet};
use crate::util::{DAY_MS, MINUTE_MS, Rng, stable_hex};

/// Largest supported `large` dataset.
pub const LARGE_MAX: u32 = 100_000;
const BLOCK: u64 = 4;

const TOPICS: [&str; 15] = [
    "quarterly numbers",
    "the offsite",
    "the new office plants",
    "Thursday standup",
    "travel receipts",
    "the reading list",
    "migration notes",
    "the bike shed",
    "holiday rota",
    "kitchen duty",
    "printer on floor two",
    "design tokens",
    "the backlog",
    "onboarding checklist",
    "parking permits",
];
const OPENERS: [&str; 6] = [
    "Quick note on",
    "Following up on",
    "Thoughts about",
    "Update:",
    "Question about",
    "Notes from",
];
const SENTENCES: [&str; 10] = [
    "I had a look this morning and it seems fine.",
    "Can we pick this up after lunch?",
    "Nothing urgent, just keeping you in the loop.",
    "The numbers are in the usual place.",
    "I added two comments, both minor.",
    "Let me know if Friday works better.",
    "Thanks for sorting this out so quickly.",
    "I think we can close this one.",
    "Happy to pair on it if that helps.",
    "Updated the doc with the decisions so far.",
];
const FIRST: [&str; 16] = [
    "Ada", "Bram", "Cleo", "Dario", "Elin", "Femi", "Greta", "Hugo", "Ines", "Jonas", "Kaia",
    "Lior", "Mira", "Nils", "Odile", "Pavel",
];
const LAST: [&str; 16] = [
    "Ashdown",
    "Brightwater",
    "Calloway",
    "Dunmore",
    "Elsworth",
    "Fairbank",
    "Glenholm",
    "Hartwell",
    "Ivesley",
    "Jessop",
    "Kingsmere",
    "Lowther",
    "Marchetti",
    "Northcott",
    "Oakridge",
    "Penhallow",
];
const DOMAINS: [&str; 3] = ["example.com", "example.org", "bulk.example"];
const ZONES: [i32; 5] = [0, 60, -300, 120, 330];

/// One generated message's content.
#[derive(Debug, Clone)]
pub(crate) struct LargeMessage {
    pub headers: ProviderMessageHeaders,
    pub snippet: Option<String>,
    pub raw: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct LargeSeed {
    seed: String,
    count: u32,
    now: i64,
    owner: EmailAddress,
}

impl LargeSeed {
    pub(crate) fn new(seed: &str, count: u32, now: i64, owner: EmailAddress) -> Self {
        Self {
            seed: seed.to_owned(),
            count: count.clamp(1, LARGE_MAX),
            now,
            owner,
        }
    }

    pub(crate) fn len(&self) -> u32 {
        self.count
    }

    fn rng(&self, tag: &str, i: u64) -> Rng {
        Rng::new(&format!("{}:{tag}:{i}", self.seed))
    }

    pub(crate) fn received_at(&self, i: u32) -> i64 {
        let count = i64::from(self.count);
        let span = DAY_MS.max((3 * 365 * DAY_MS).min(count * 20 * MINUTE_MS));
        self.now - span + span * (i64::from(i) + 1) / (count + 1)
    }

    /// (location, user labels, flags), from a stream separate from content.
    pub(crate) fn placement(&self, i: u32) -> (Location, Vec<String>, ProviderMessageFlags) {
        let mut r = self.rng("large-place", u64::from(i));
        let x = r.next_f64();
        let location = if x < 0.1 {
            Location::Inbox
        } else if x < 0.78 {
            Location::Archive
        } else if x < 0.9 {
            Location::Sent
        } else if x < 0.95 {
            Location::Archive
        } else if x < 0.98 {
            Location::Trash
        } else {
            Location::Junk
        };
        let labels = if location == Location::Archive && r.chance(0.08) {
            vec!["label:Bulk".to_owned()]
        } else {
            Vec::new()
        };
        let flags = ProviderMessageFlags {
            seen: location != Location::Inbox || r.chance(0.6),
            flagged: r.chance(0.02),
            answered: false,
            draft: false,
        };
        (location, labels, flags)
    }

    /// Indices are grouped in blocks of four; the first `len` of a block form
    /// one conversation. Returns (thread start, position in thread).
    fn thread_info(&self, i: u32) -> (u64, u64) {
        let index = u64::from(i);
        let block = index / BLOCK;
        let len = self.rng("large-block", block).int(1, BLOCK);
        let pos = index % BLOCK;
        if pos < len {
            (block * BLOCK, pos)
        } else {
            (index, 0)
        }
    }

    pub(crate) fn thread_id(&self, i: u32) -> String {
        format!("large-thread-{}", self.thread_info(i).0)
    }

    fn message_id(&self, index: u64) -> String {
        format!(
            "<large-{index}-{}@bulk.example>",
            stable_hex(&format!("{}:{index}", self.seed), 10)
        )
    }

    /// Index of a generated Message-ID, if it is one of this dataset's.
    pub(crate) fn index_of_message_id(&self, message_id: &str) -> Option<u32> {
        let rest = message_id.strip_prefix("<large-")?;
        let index: u32 = rest.split('-').next()?.parse().ok()?;
        (index < self.count && self.message_id(u64::from(index)) == message_id).then_some(index)
    }

    pub(crate) fn message(&self, i: u32) -> LargeMessage {
        let index = u64::from(i);
        let mut r = self.rng("large", index);
        let received_at = self.received_at(i);
        let (thread_start, position) = self.thread_info(i);
        let mut topic_rng = self.rng("large-topic", thread_start);
        let topic = format!(
            "{} {}",
            topic_rng.pick(&OPENERS).copied().unwrap_or("Update:"),
            topic_rng.pick(&TOPICS).copied().unwrap_or("the backlog"),
        );
        let first = r.pick(&FIRST).copied().unwrap_or("Ada");
        let last = r.pick(&LAST).copied().unwrap_or("Ashdown");
        let domain = r.pick(&DOMAINS).copied().unwrap_or("example.com");
        let zone = r.pick(&ZONES).copied().unwrap_or(0);
        let other = EmailAddress {
            name: Some(format!("{first} {last}")),
            address: format!("{}.{}@{domain}", first.to_lowercase(), last.to_lowercase()),
        };
        let (location, _, _) = self.placement(i);
        let sent = location == Location::Sent;
        let (from, to) = if sent {
            (self.owner.clone(), vec![other])
        } else {
            (other, vec![self.owner.clone()])
        };
        let subject = if position == 0 {
            topic
        } else {
            format!("Re: {topic}")
        };
        let references: Vec<String> = (0..position)
            .map(|k| self.message_id(thread_start + k))
            .collect();
        let in_reply_to = (position > 0).then(|| self.message_id(index - 1));
        let signature = from
            .name
            .as_deref()
            .and_then(|n| n.split(' ').next())
            .unwrap_or("")
            .to_owned();
        let text = format!(
            "{} {}\n\n{signature}",
            r.pick(&SENTENCES).copied().unwrap_or(""),
            r.pick(&SENTENCES).copied().unwrap_or(""),
        );
        let message_id = self.message_id(index);
        let delay = i64::try_from(r.int(1, 30)).unwrap_or(1) * 1000;
        let date_ms = (received_at - delay).div_euclid(1000) * 1000;
        let raw = compose(&SimpleMessage {
            message_id: &message_id,
            date_ms,
            zone_minutes: zone,
            from: &from,
            to: &to,
            subject: &subject,
            text: &text,
            in_reply_to: in_reply_to.as_deref(),
            references: &references,
        });
        LargeMessage {
            headers: ProviderMessageHeaders {
                message_id: Some(message_id),
                in_reply_to,
                references,
                subject,
                date: Instant::from_millis(date_ms).ok(),
                from: vec![from],
                to,
                cc: Vec::new(),
                bcc: Vec::new(),
                reply_to: Vec::new(),
                ..ProviderMessageHeaders::default()
            },
            snippet: make_snippet(&text),
            raw,
        }
    }

    pub(crate) fn raw(&self, i: u32) -> Bytes {
        Bytes::from(self.message(i).raw)
    }
}
