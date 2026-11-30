//! Sync cursor: JSON persisted by the engine atomically with each batch.
//! Validated on the way in; anything unexpected is `invalid_cursor`.

use std::collections::BTreeMap;

use offtray_contracts::provider::ProviderError;
use serde::{Deserialize, Serialize};

use crate::uidset::UidSet;

/// Per-folder incremental state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderState {
    /// UIDVALIDITY the state belongs to.
    pub v: u32,
    /// Baseline: every UID below it was considered by the initial window or
    /// an earlier incremental pass. Recorded before listing existing mail.
    pub n: u32,
    /// HIGHESTMODSEQ after the last completed pass (CONDSTORE).
    pub m: Option<u64>,
    /// UIDs reported to the engine, as a sequence set.
    pub k: String,
    /// Initial sync in progress: window UIDs below this value are still
    /// pending. `None` when the initial window is done.
    pub i: Option<u32>,
    /// Rotating offset of the bounded flag re-poll (no CONDSTORE).
    pub p: u32,
    /// Without CONDSTORE: last reported flags of the known UIDs (run-length
    /// encoded, in UID order), so a re-poll reports only real changes.
    #[serde(default)]
    pub f: Option<String>,
}

/// Stage of the folder at the head of the current pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Initial,
    New,
    Flags,
    Removals,
}

/// A pass over all selectable folders, in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    /// Folder keys still to process; the head is the current one.
    pub queue: Vec<String>,
    pub stage: Stage,
    /// The head folder's state was created in this pass (its flags are fresh).
    pub fresh: bool,
    /// HIGHESTMODSEQ to record when the head folder completes.
    pub modseq_target: Option<u64>,
    /// Flag changes already reported for UIDs up to this value (resume point).
    pub flags_after: u32,
    /// Flag re-poll offset to record when the head folder completes.
    pub poll_next: Option<u32>,
}

impl Pass {
    pub fn new(queue: Vec<String>) -> Self {
        Self {
            queue,
            stage: Stage::Initial,
            fresh: false,
            modseq_target: None,
            flags_after: 0,
            poll_next: None,
        }
    }

    /// Moves to the next folder.
    pub fn advance(&mut self) {
        if !self.queue.is_empty() {
            self.queue.remove(0);
        }
        self.stage = Stage::Initial;
        self.fresh = false;
        self.modseq_target = None;
        self.flags_after = 0;
        self.poll_next = None;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncCursor {
    pub version: u8,
    /// Initial-sync window lower bound (epoch ms), chosen at the first sync.
    pub since: Option<i64>,
    /// Messages reported by initial windows so far.
    pub done: u64,
    /// Mailbox signature per key, so only changed mailboxes are reported.
    pub mailboxes: BTreeMap<String, String>,
    pub folders: BTreeMap<String, FolderState>,
    pub pass: Option<Pass>,
}

impl SyncCursor {
    pub const VERSION: u8 = 1;

    pub fn new(since: Option<i64>) -> Self {
        Self {
            version: Self::VERSION,
            since,
            done: 0,
            mailboxes: BTreeMap::new(),
            folders: BTreeMap::new(),
            pass: None,
        }
    }

    pub fn parse(text: &str) -> Result<Self, ProviderError> {
        let invalid = |d: &str| {
            ProviderError::invalid_cursor("Sync state is invalid.")
                .with_diagnostic(format!("cursor:{d}"))
        };
        if text.len() > 16 * 1024 * 1024 {
            return Err(invalid("size"));
        }
        let cursor: Self = serde_json::from_str(text).map_err(|_| invalid("schema"))?;
        if cursor.version != Self::VERSION {
            return Err(invalid("version"));
        }
        for f in cursor.folders.values() {
            if f.v == 0 || f.n == 0 || UidSet::parse(&f.k).is_none() {
                return Err(invalid("folder"));
            }
        }
        Ok(cursor)
    }

    pub fn serialize(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Flags as 4 bits: seen 1, flagged 2, answered 4, draft 8.
pub fn flag_bits(f: offtray_contracts::provider::ProviderMessageFlags) -> u8 {
    u8::from(f.seen)
        | (u8::from(f.flagged) << 1)
        | (u8::from(f.answered) << 2)
        | (u8::from(f.draft) << 3)
}

const UNKNOWN: u8 = 16;

/// Run-length encodes the flags of `known` (unknown flags as `u`):
/// `<code><count>` tokens separated by commas, e.g. `1120,30,u2`.
pub fn encode_flags(known: &UidSet, memo: &BTreeMap<u32, u8>) -> String {
    let mut out = String::new();
    let mut run: Option<(u8, u64)> = None;
    let flush = |out: &mut String, (code, n): (u8, u64)| {
        if !out.is_empty() {
            out.push(',');
        }
        if code == UNKNOWN {
            out.push('u');
        } else {
            out.push(char::from_digit(u32::from(code), 16).unwrap_or('u'));
        }
        out.push_str(&n.to_string());
    };
    for uid in known.iter() {
        let code = memo.get(&uid).copied().unwrap_or(UNKNOWN);
        run = match run {
            Some((c, n)) if c == code => Some((c, n + 1)),
            Some(prev) => {
                flush(&mut out, prev);
                Some((code, 1))
            }
            None => Some((code, 1)),
        };
    }
    if let Some(prev) = run {
        flush(&mut out, prev);
    }
    out
}

/// Inverse of [`encode_flags`]; anything inconsistent yields an empty memo
/// (every polled message is then reported once).
pub fn decode_flags(known: &UidSet, text: &str) -> BTreeMap<u32, u8> {
    let mut codes = Vec::new();
    if !text.is_empty() {
        for token in text.split(',') {
            let mut chars = token.chars();
            let code = match chars.next() {
                Some('u') => UNKNOWN,
                Some(c) => match c.to_digit(16).and_then(|d| u8::try_from(d).ok()) {
                    Some(d) => d,
                    None => return BTreeMap::new(),
                },
                None => return BTreeMap::new(),
            };
            let Ok(n) = chars.as_str().parse::<u64>() else {
                return BTreeMap::new();
            };
            if n == 0 || codes.len() as u64 + n > known.len_u64() {
                return BTreeMap::new();
            }
            codes.extend(std::iter::repeat_n(code, usize::try_from(n).unwrap_or(0)));
        }
    }
    if codes.len() as u64 != known.len_u64() {
        return BTreeMap::new();
    }
    known
        .iter()
        .zip(codes)
        .filter(|(_, c)| *c != UNKNOWN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_cursors() {
        for bad in [
            "",
            "not json",
            "{}",
            r#"{"version":7,"since":null,"done":0,"mailboxes":{},"folders":{},"pass":null}"#,
            r#"{"version":1,"since":null,"done":0,"mailboxes":{},"folders":{"x":{"v":1,"n":1,"m":null,"k":"1:a","i":null,"p":0}},"pass":null}"#,
            r#"{"version":1,"since":null,"done":0,"mailboxes":{},"folders":{},"pass":null,"extra":1}"#,
        ] {
            assert_eq!(
                SyncCursor::parse(bad).err().map(|e| e.category),
                Some(offtray_contracts::ErrorCategory::InvalidCursor),
                "{bad}"
            );
        }
        let known = UidSet::parse("1:4,9").unwrap_or_default();
        let memo: BTreeMap<u32, u8> = [(1, 1), (2, 1), (3, 3), (9, 0)].into_iter().collect();
        let text = encode_flags(&known, &memo);
        assert_eq!(text, "12,31,u1,01");
        assert_eq!(decode_flags(&known, &text), memo);
        assert!(decode_flags(&known, "16").is_empty());
        assert!(decode_flags(&known, "14").is_empty());
        assert!(decode_flags(&known, "zz").is_empty());
        let ok = SyncCursor::new(Some(5));
        assert_eq!(SyncCursor::parse(&ok.serialize()).ok(), Some(ok));
    }
}
