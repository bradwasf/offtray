//! Pull-based sync over the server state.
//!
//! An initial sync records its baseline (the change-log head) in the first
//! cursor, emits mailboxes and then every message that existed at the
//! baseline, and continues with the change log from the baseline. Mail that
//! arrives during an initial sync is therefore reported by the log replay,
//! never lost and never duplicated. Every cursor is resumable.

use std::collections::HashSet;

use offtray_contracts::domain::SyncProgress;
use offtray_contracts::provider::{ProviderError, SyncBatch, SyncChange, SyncRequest};

use super::state::{LogEntry, State};
use crate::cursor::{self, CursorState};
use crate::util::Rng;

/// A computed batch plus what the adapter must remember for `wait_for_changes`.
pub(crate) struct Pulled {
    pub batch: SyncBatch,
    /// Highest change-log sequence covered by the returned cursor.
    pub covered_seq: u64,
    pub epoch: u32,
}

impl State {
    fn generation(&self) -> i64 {
        self.seed.anchor_ms
    }

    pub(crate) fn sync_batch(&self, request: &SyncRequest) -> Result<Pulled, ProviderError> {
        let batch_size = request.batch_size.max(1);
        let mut state = match &request.cursor {
            None => {
                let since = request.since.map(offtray_contracts::Instant::as_millis);
                CursorState::Initial {
                    g: self.generation(),
                    e: self.epoch,
                    b: self.seq,
                    r: -1,
                    d: 0,
                    t: self.count_initial(self.seq, since),
                    mk: 0,
                    sn: since,
                }
            }
            Some(c) => {
                let decoded = cursor::decode(c)?;
                let (g, e) = decoded.generation();
                if g != self.generation() {
                    return Err(cursor::invalid("cursor:generation"));
                }
                if e != self.epoch {
                    return Err(cursor::invalid("cursor:epoch"));
                }
                decoded
            }
        };
        loop {
            match state {
                CursorState::Initial { b, t, .. } => {
                    if b > self.seq || b < self.log_start {
                        return Err(cursor::invalid("cursor:baseline"));
                    }
                    let (changes, next) = self.initial_batch(state, batch_size);
                    if changes.is_empty() && matches!(next, CursorState::History { .. }) {
                        state = next;
                        continue;
                    }
                    let (done, more) = match next {
                        CursorState::Initial { d, .. } => (d, true),
                        CursorState::History { s, .. } => (t, s < self.seq),
                    };
                    return Ok(Pulled {
                        batch: SyncBatch {
                            changes,
                            cursor: cursor::encode(&next),
                            progress: Some(SyncProgress {
                                done,
                                total: Some(t),
                            }),
                            more,
                        },
                        covered_seq: b,
                        epoch: self.epoch,
                    });
                }
                CursorState::History { s, .. } => {
                    if s < self.log_start || s > self.seq {
                        return Err(cursor::invalid("cursor:history"));
                    }
                    let (changes, next_seq) = self.incremental_batch(state, batch_size);
                    let next = match state {
                        CursorState::History { g, e, sn, .. } => CursorState::History {
                            g,
                            e,
                            s: next_seq,
                            sn,
                        },
                        CursorState::Initial { .. } => state,
                    };
                    return Ok(Pulled {
                        batch: SyncBatch {
                            changes,
                            cursor: cursor::encode(&next),
                            progress: None,
                            more: next_seq < self.seq,
                        },
                        covered_seq: next_seq,
                        epoch: self.epoch,
                    });
                }
            }
        }
    }

    /// Messages an initial sync with this baseline and `since` will emit.
    fn count_initial(&self, baseline: u64, since: Option<i64>) -> u64 {
        let count = self
            .row_ids_after(-1)
            .filter_map(|row| self.row_brief(row))
            .filter(|(at, created)| *created <= baseline && since.is_none_or(|s| *at >= s))
            .count();
        u64::try_from(count).unwrap_or(u64::MAX)
    }

    fn initial_batch(
        &self,
        state: CursorState,
        batch_size: usize,
    ) -> (Vec<SyncChange>, CursorState) {
        let CursorState::Initial {
            g,
            e,
            b,
            r,
            d,
            t,
            mk,
            sn,
        } = state
        else {
            return (Vec::new(), state);
        };
        let mut changes = Vec::new();
        let mut mk = mk;
        let mut announced: HashSet<&str> = HashSet::new();
        for mb in &self.mailboxes {
            if mb.ord <= mk {
                announced.insert(&mb.key);
                continue;
            }
            if mb.created_seq > b {
                continue;
            }
            if changes.len() >= batch_size {
                let next = CursorState::Initial {
                    g,
                    e,
                    b,
                    r,
                    d,
                    t,
                    mk,
                    sn,
                };
                return (changes, next);
            }
            changes.push(SyncChange::MailboxUpsert {
                mailbox: Self::to_provider_mailbox(mb),
            });
            announced.insert(&mb.key);
            mk = mb.ord;
        }
        let mut r = r;
        let mut d = d;
        for row in self.row_ids_after(r) {
            let Some((at, created)) = self.row_brief(row) else {
                continue;
            };
            if created > b {
                continue;
            }
            if sn.is_some_and(|since| at < since) {
                r = i64::from(row);
                continue;
            }
            if changes.len() >= batch_size {
                let next = CursorState::Initial {
                    g,
                    e,
                    b,
                    r,
                    d,
                    t,
                    mk,
                    sn,
                };
                return (changes, next);
            }
            let Some(state_row) = self.row_at(row) else {
                continue;
            };
            // A label created after the baseline is announced before the first
            // message that carries it.
            for key in &state_row.mailbox_keys {
                if announced.contains(key.as_str()) {
                    continue;
                }
                if let Some(mb) = self.mailbox(key) {
                    changes.push(SyncChange::MailboxUpsert {
                        mailbox: Self::to_provider_mailbox(mb),
                    });
                    announced.insert(&mb.key);
                }
            }
            changes.push(SyncChange::MessageUpsert {
                message: Box::new(self.to_provider_message(&state_row)),
            });
            r = i64::from(row);
            d += 1;
        }
        (changes, CursorState::History { g, e, s: b, sn })
    }

    /// Up to `batch_size` changes after the cursor's sequence; returns the
    /// changes and the last sequence consumed.
    fn incremental_batch(&self, state: CursorState, batch_size: usize) -> (Vec<SyncChange>, u64) {
        let CursorState::History { s, sn, .. } = state else {
            return (Vec::new(), self.seq);
        };
        // Duplication may double a batch: take half as many entries then.
        let limit = if self.chaos.duplicate {
            (batch_size / 2).max(1)
        } else {
            batch_size
        };
        let start = self.log_index_after(s);
        let mut changes = Vec::new();
        let mut last = s;
        for entry in self.log.iter().skip(start) {
            if changes.len() >= limit {
                break;
            }
            if let Some(change) = self.to_change(entry, sn) {
                changes.push(change);
            }
            last = entry.seq();
        }
        (self.apply_chaos(changes, last), last)
    }

    fn to_change(&self, entry: &LogEntry, since: Option<i64>) -> Option<SyncChange> {
        let live = |row: u32| {
            self.row_at(row)
                .filter(|r| since.is_none_or(|s| r.received_at >= s))
        };
        match entry {
            LogEntry::Add { row, .. } => live(*row).map(|r| SyncChange::MessageUpsert {
                message: Box::new(self.to_provider_message(&r)),
            }),
            LogEntry::Flags { row, .. } => live(*row).map(|r| SyncChange::MessageFlags {
                key: r.key,
                flags: r.flags,
            }),
            LogEntry::Labels {
                row, add, remove, ..
            } => live(*row).map(|r| SyncChange::MessageMailboxes {
                key: r.key,
                add: add.clone(),
                remove: remove.clone(),
            }),
            LogEntry::Remove { key, .. } => Some(SyncChange::MessageRemove { key: key.clone() }),
            LogEntry::Mailbox { key, .. } => {
                self.mailbox(key).map(|mb| SyncChange::MailboxUpsert {
                    mailbox: Self::to_provider_mailbox(mb),
                })
            }
            LogEntry::MailboxRemove { key, .. } => Some(SyncChange::MailboxRemove {
                mailbox_key: key.clone(),
            }),
            LogEntry::MailboxReset { key, .. } => Some(SyncChange::MailboxReset {
                mailbox_key: key.clone(),
            }),
        }
    }

    /// Duplicated and/or reordered delivery, deterministic per batch.
    fn apply_chaos(&self, changes: Vec<SyncChange>, seq: u64) -> Vec<SyncChange> {
        if (!self.chaos.duplicate && !self.chaos.reorder) || changes.is_empty() {
            return changes;
        }
        let mut rng = Rng::new(&format!("{}:chaos:{seq}", self.seed.id));
        let mut out = Vec::with_capacity(changes.len() * 2);
        for c in changes {
            if self.chaos.duplicate && rng.chance(0.5) {
                out.push(c.clone());
            }
            out.push(c);
        }
        if self.chaos.reorder {
            rng.shuffle(&mut out);
        }
        out
    }
}
