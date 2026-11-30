//! [`MockMailServer`]: provider-side state of one synthetic account.
//!
//! It models either a Gmail-like **labels** provider (many-to-many labels,
//! native threads, archive = drop the inbox label, automatic Sent copies,
//! history-style change log) or an IMAP-like **folders** provider (one
//! folder per message copy, a move re-keys the message, UIDVALIDITY resets,
//! no native threads, the client appends Sent copies).
//!
//! Seeded messages are derived from the dataset on demand; only rows that
//! were touched or added live in memory. Besides the operations
//! [`MockProvider`](crate::MockProvider) uses, the server exposes a control
//! API for tests and demos (see the crate README).

mod snapshot;
mod state;
mod sync;

use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{EmailAddress, MailboxKind, MailboxRole};
use offtray_contracts::provider::{
    MutationItemOutcome, MutationItemStatus, MutationOutcome, ProviderError, ProviderIdentity,
    ProviderMailbox, ProviderMessage, ProviderMessageFlags, ProviderMutation, SyncRequest,
};
use tokio::sync::watch;

pub use snapshot::SnapshotError;
pub use state::{Chaos, Flag, SentOutcome, SentRecord, SystemFolder};

use crate::data::{DatasetSpec, Seed};
use crate::failures::FailureInjector;
use crate::live::LiveDemoSlot;
use crate::mime::{SimpleMessage, compose};
use crate::time::MockTime;
use crate::util::stable_hex;
use snapshot::SnapConfig;
use state::{LogEntry, MailboxState, State};
pub(crate) use sync::Pulled;

/// Default number of change-log entries kept; older cursors become invalid.
pub const DEFAULT_MAX_LOG_ENTRIES: usize = 50_000;

/// Options for [`MockMailServer::deliver`].
#[derive(Debug, Clone, Default)]
pub struct DeliverOptions {
    /// Target mailbox key; the inbox when `None`.
    pub mailbox_key: Option<String>,
    /// Initial flags (default: all clear).
    pub flags: ProviderMessageFlags,
    /// Receive time; the server clock's "now" when `None`.
    pub received_at: Option<Instant>,
    /// Labels model: further labels the message carries.
    pub labels: Vec<String>,
}

/// Builds a [`MockMailServer`].
#[derive(Debug, Clone)]
pub struct MockServerBuilder {
    dataset: DatasetSpec,
    model: MailboxModel,
    seed: String,
    time: Option<MockTime>,
    anchor: Option<Instant>,
    omit: Vec<SystemFolder>,
    max_log_entries: usize,
}

impl MockServerBuilder {
    #[must_use]
    pub fn dataset(mut self, dataset: DatasetSpec) -> Self {
        self.dataset = dataset;
        self
    }

    #[must_use]
    pub fn model(mut self, model: MailboxModel) -> Self {
        self.model = model;
        self
    }

    /// Seed of generated data (`large`, live demo); default `offtray-demo-v1`.
    #[must_use]
    pub fn seed(mut self, seed: impl Into<String>) -> Self {
        self.seed = seed.into();
        self
    }

    /// Time source; default a [`VirtualClock`](crate::VirtualClock) at the anchor.
    #[must_use]
    pub fn time(mut self, time: MockTime) -> Self {
        self.time = Some(time);
        self
    }

    /// The instant the dataset is anchored ("rebased") to; default the clock's now.
    #[must_use]
    pub fn anchor(mut self, anchor: Instant) -> Self {
        self.anchor = Some(anchor);
        self
    }

    /// Folders model: system folders this account does not have.
    #[must_use]
    pub fn omit_mailboxes(mut self, omit: &[SystemFolder]) -> Self {
        self.omit = omit.to_vec();
        self
    }

    #[must_use]
    pub fn max_log_entries(mut self, n: usize) -> Self {
        self.max_log_entries = n;
        self
    }

    pub fn build(self) -> Result<Arc<MockMailServer>, ProviderError> {
        let time = match (self.time, self.anchor) {
            (Some(t), _) => t,
            (None, Some(a)) => MockTime::virtual_at(a),
            (None, None) => MockTime::virtual_at(crate::DEMO_REFERENCE_NOW),
        };
        let anchor = self.anchor.unwrap_or_else(|| time.now());
        let seed = Seed::new(&self.dataset, &self.seed, anchor.as_millis())?;
        let mut omit = self.omit;
        omit.sort();
        omit.dedup();
        let state = State::new(self.model, seed, omit, self.max_log_entries);
        Ok(Arc::new(MockMailServer {
            dataset: self.dataset,
            seed: self.seed,
            time,
            state: Mutex::new(state),
            version: watch::Sender::new(0),
            failures: FailureInjector::default(),
            live: LiveDemoSlot::default(),
        }))
    }
}

/// Provider-side state of one mock account. Share it with `Arc`.
#[derive(Debug)]
pub struct MockMailServer {
    dataset: DatasetSpec,
    seed: String,
    time: MockTime,
    state: Mutex<State>,
    /// Bumped on every state change (wakes `wait_for_changes`, persistence).
    version: watch::Sender<u64>,
    failures: FailureInjector,
    pub(crate) live: LiveDemoSlot,
}

fn flags_of(list: &[Flag]) -> Vec<Flag> {
    list.to_vec()
}

impl MockMailServer {
    pub fn builder() -> MockServerBuilder {
        MockServerBuilder {
            dataset: DatasetSpec::Demo(crate::Persona::Personal),
            model: MailboxModel::Labels,
            seed: crate::DEFAULT_SEED.to_owned(),
            time: None,
            anchor: None,
            omit: Vec::new(),
            max_log_entries: DEFAULT_MAX_LOG_ENTRIES,
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs `f` on the state and bumps the version when it reports a change.
    fn change<R>(&self, f: impl FnOnce(&mut State) -> (R, bool)) -> R {
        let (result, changed) = {
            let mut state = self.lock();
            f(&mut state)
        };
        if changed {
            self.notify();
        }
        result
    }

    pub(crate) fn notify(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }

    /* -------------------------------------------------------- inspection */

    pub fn model(&self) -> MailboxModel {
        self.lock().model
    }

    pub fn dataset(&self) -> &DatasetSpec {
        &self.dataset
    }

    pub fn seed(&self) -> &str {
        &self.seed
    }

    pub fn time(&self) -> &MockTime {
        &self.time
    }

    pub fn failures(&self) -> &FailureInjector {
        &self.failures
    }

    /// Instant the seeded data is anchored to.
    pub fn anchor(&self) -> Instant {
        Instant::from_millis(self.lock().seed.anchor_ms).unwrap_or(Instant::UNIX_EPOCH)
    }

    /// Whole-week shift applied to a demo pack (zero for other datasets).
    pub fn rebase_shift_ms(&self) -> i64 {
        match &self.lock().seed.data {
            crate::data::SeedData::Demo { shift_ms, .. } => *shift_ms,
            _ => 0,
        }
    }

    pub fn owner(&self) -> EmailAddress {
        self.lock().seed.profile.owner.clone()
    }

    /// Change notifications: the value changes on every state change.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    /// Current state version (bumped on every change).
    pub fn version(&self) -> u64 {
        *self.version.borrow()
    }

    /// Change-log head and cursor epoch.
    pub fn head(&self) -> (u64, u32) {
        let s = self.lock();
        (s.seq, s.epoch)
    }

    pub fn credentials_revoked(&self) -> bool {
        self.lock().revoked
    }

    pub fn list_mailboxes(&self) -> Vec<ProviderMailbox> {
        self.lock()
            .mailboxes
            .iter()
            .map(State::to_provider_mailbox)
            .collect()
    }

    pub fn list_identities(&self) -> Vec<ProviderIdentity> {
        self.lock().seed.profile.identities.clone()
    }

    pub fn role_key(&self, role: MailboxRole) -> Option<String> {
        self.lock().role_key(role)
    }

    /// Key of the (first) mailbox with this display name.
    pub fn mailbox_key_by_name(&self, name: &str) -> Option<String> {
        self.lock()
            .mailboxes
            .iter()
            .find(|m| m.name == name)
            .map(|m| m.key.clone())
    }

    /// Number of seeded messages.
    pub fn seeded_count(&self) -> u32 {
        self.lock().base_count()
    }

    /// Rows held in memory (touched, added or tombstoned). Seeded rows that
    /// were never touched are derived on demand and not counted.
    pub fn materialized_rows(&self) -> usize {
        self.lock().touched.len()
    }

    /// Every live message as provider metadata, in row order.
    pub fn all_messages(&self) -> Vec<ProviderMessage> {
        let s = self.lock();
        s.rows().map(|r| s.to_provider_message(&r)).collect()
    }

    pub fn message(&self, key: &str) -> Option<ProviderMessage> {
        let s = self.lock();
        s.row_by_key(key).map(|r| s.to_provider_message(&r))
    }

    pub fn raw(&self, key: &str) -> Option<Bytes> {
        let s = self.lock();
        s.row_by_key(key).map(|r| s.raw_of(&r))
    }

    /// Keys of live messages whose Message-ID header equals `message_id`.
    pub fn find_keys_by_message_id(&self, message_id: &str) -> Vec<String> {
        let s = self.lock();
        let seeded = s.seed.index_of_message_id(message_id);
        let mut out = Vec::new();
        if let Some(i) = seeded
            && !s.touched.contains_key(&i)
            && let Some(r) = s.row_at(i)
        {
            out.push((r.row, r.key));
        }
        for r in s.touched.values().filter(|r| !r.removed) {
            let matches = match (&r.extra, r.base) {
                (Some(extra), _) => extra.meta.headers.message_id.as_deref() == Some(message_id),
                (None, Some(base)) => seeded == Some(base),
                (None, None) => false,
            };
            if matches {
                out.push((r.row, r.key.clone()));
            }
        }
        out.sort();
        out.into_iter().map(|(_, k)| k).collect()
    }

    /// Messages the provider accepted for delivery, oldest first.
    pub fn sent_log(&self) -> Vec<SentRecord> {
        self.lock().sent.clone()
    }

    /* ------------------------------------------------- provider-facing */

    pub(crate) fn pull(&self, request: &SyncRequest) -> Result<Pulled, ProviderError> {
        self.lock().sync_batch(request)
    }

    pub(crate) fn fetch_raw(&self, key: &str) -> Result<Bytes, ProviderError> {
        // Reading never changes flags (BODY.PEEK / format=raw semantics).
        self.raw(key)
            .ok_or_else(|| ProviderError::not_found("Message not found."))
    }

    pub(crate) fn apply_mutation(
        &self,
        mutation: &ProviderMutation,
        partial: Option<&crate::failures::PartialFailure>,
    ) -> Result<MutationOutcome, ProviderError> {
        self.change(|s| {
            let seq = s.seq;
            let result = s.apply_mutation(mutation, partial);
            let changed = s.seq != seq;
            (result, changed)
        })
    }

    pub(crate) fn save_draft(
        &self,
        raw: Bytes,
        replace_key: Option<&str>,
    ) -> Result<String, ProviderError> {
        let now = self.time.now_ms();
        self.change(|s| match s.save_draft(raw, replace_key, now) {
            Ok(row) => (Ok(row.key), true),
            Err(e) => (Err(e), false),
        })
    }

    pub(crate) fn delete_draft(&self, key: &str) -> Result<(), ProviderError> {
        self.change(|s| match s.delete_draft(key) {
            Ok(changed) => (Ok(()), changed),
            Err(e) => (Err(e), false),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit(
        &self,
        raw: Bytes,
        envelope_from: &str,
        envelope_to: &[String],
        identity_key: &str,
        message_id: &str,
        outcome: SentOutcome,
    ) -> Result<(), ProviderError> {
        let now = self.time.now_ms();
        self.change(|s| {
            let result = s.submit(
                raw,
                envelope_from,
                envelope_to,
                identity_key,
                message_id,
                outcome,
                now,
            );
            (result, true)
        })
    }

    /// Appends raw bytes to a mailbox as the client would (IMAP APPEND).
    pub fn append(
        &self,
        raw: Bytes,
        mailbox_key: &str,
        flags: ProviderMessageFlags,
    ) -> Result<String, ProviderError> {
        let now = self.time.now_ms();
        self.change(|s| match s.append_raw(raw, mailbox_key, flags, now, &[]) {
            Ok(row) => (Ok(row.key), true),
            Err(e) => (Err(e), false),
        })
    }

    /* ================================================== control API */

    /// Delivers a raw message as if it arrived from outside. Returns its key.
    pub fn deliver(&self, raw: Bytes, options: &DeliverOptions) -> Result<String, ProviderError> {
        let received_at = options
            .received_at
            .map_or_else(|| self.time.now_ms(), Instant::as_millis);
        self.change(|s| {
            let target = match options.mailbox_key.clone() {
                Some(k) => k,
                None => match s.role_key(MailboxRole::Inbox) {
                    Some(k) => k,
                    None => return (Err(ProviderError::not_found("No inbox.")), false),
                },
            };
            match s.append_raw(raw, &target, options.flags, received_at, &options.labels) {
                Ok(row) => (Ok(row.key), true),
                Err(e) => (Err(e), false),
            }
        })
    }

    /// Delivers a simple text message from `from` to the owner, now.
    pub fn deliver_text(
        &self,
        from: &EmailAddress,
        subject: &str,
        text: &str,
    ) -> Result<String, ProviderError> {
        let now = self.time.now_ms();
        let (owner, message_id) = {
            let s = self.lock();
            let id = format!(
                "<delivered-{}@mail.example>",
                stable_hex(&format!("{}:{}:{subject}", s.seed.id, s.seq), 16)
            );
            (s.seed.profile.owner.clone(), id)
        };
        let raw = compose(&SimpleMessage {
            message_id: &message_id,
            date_ms: now,
            zone_minutes: 0,
            from,
            to: std::slice::from_ref(&owner),
            subject,
            text,
            in_reply_to: None,
            references: &[],
        });
        self.deliver(Bytes::from(raw), &DeliverOptions::default())
    }

    /// Changes flags as another mail client would.
    pub fn set_flags_externally(
        &self,
        keys: &[String],
        add: &[Flag],
        remove: &[Flag],
    ) -> MutationOutcome {
        let (add, remove) = (flags_of(add), flags_of(remove));
        self.change(|s| {
            let mut changed = false;
            let items = keys
                .iter()
                .map(|key| {
                    let status = match s.row_by_key(key) {
                        None => MutationItemStatus::NotFound,
                        Some(r) => {
                            if s.set_flags(r.row, &add, &remove) {
                                changed = true;
                                MutationItemStatus::Applied
                            } else {
                                MutationItemStatus::Noop
                            }
                        }
                    };
                    MutationItemOutcome {
                        key: key.clone(),
                        status,
                        new_key: None,
                        new_mailbox_key: None,
                        error: None,
                    }
                })
                .collect();
            (MutationOutcome { items }, changed)
        })
    }

    /// Applies any mutation as another client would (moves, labels, archive).
    pub fn mutate_externally(
        &self,
        mutation: &ProviderMutation,
    ) -> Result<MutationOutcome, ProviderError> {
        self.apply_mutation(mutation, None)
    }

    /// Permanently removes messages (another client expunged them).
    pub fn expunge(&self, keys: &[String]) -> usize {
        self.change(|s| {
            let mut n = 0;
            for key in keys {
                if let Some(r) = s.row_by_key(key) {
                    s.remove_row(r.row, false);
                    n += 1;
                }
            }
            (n, n > 0)
        })
    }

    /// Creates a user mailbox (label or folder). Returns its key.
    pub fn create_mailbox(
        &self,
        name: &str,
        parent_key: Option<&str>,
    ) -> Result<String, ProviderError> {
        self.change(|s| {
            let parent_path = match parent_key {
                Some(p) => match s.mailbox(p) {
                    Some(m) => m.path.clone(),
                    None => {
                        return (
                            Err(ProviderError::not_found("Parent mailbox not found.")),
                            false,
                        );
                    }
                },
                None => Vec::new(),
            };
            let (key, kind) = match s.model {
                MailboxModel::Labels => {
                    (format!("Label_{}", s.next_mailbox_ord), MailboxKind::Label)
                }
                MailboxModel::Folders => (format!("F{}", s.next_mailbox_ord), MailboxKind::Folder),
            };
            let mut path = parent_path;
            path.push(name.to_owned());
            let created_seq = s.seq + 1;
            let key = s.add_mailbox(MailboxState {
                key,
                ord: 0,
                kind,
                role: None,
                name: name.to_owned(),
                path,
                parent_key: parent_key.map(str::to_owned),
                selectable: true,
                uid_validity: 0,
                initial_uid_validity: 0,
                uid_next: 0,
                created_seq,
                logical_id: None,
            });
            let k = key.clone();
            s.append(|seq| LogEntry::Mailbox { s: seq, key: k });
            (Ok(key), true)
        })
    }

    /// Renames a mailbox; children follow.
    pub fn rename_mailbox(&self, key: &str, name: &str) -> Result<(), ProviderError> {
        self.change(|s| {
            let Some(mb) = s.mailboxes.iter_mut().find(|m| m.key == key) else {
                return (Err(ProviderError::not_found("Mailbox not found.")), false);
            };
            name.clone_into(&mut mb.name);
            mb.path.pop();
            mb.path.push(name.to_owned());
            let path = mb.path.clone();
            let k = key.to_owned();
            s.append(|seq| LogEntry::Mailbox { s: seq, key: k });
            let children: Vec<String> = s
                .mailboxes
                .iter()
                .filter(|m| m.parent_key.as_deref() == Some(key))
                .map(|m| m.key.clone())
                .collect();
            for child in children {
                if let Some(c) = s.mailboxes.iter_mut().find(|m| m.key == child) {
                    c.path = path.iter().cloned().chain([c.name.clone()]).collect();
                }
                s.append(|seq| LogEntry::Mailbox { s: seq, key: child });
            }
            (Ok(()), true)
        })
    }

    /// Deletes a user mailbox. Labels: the label disappears from its messages
    /// (announced by `mailbox_remove` only). Folders: the folder and every
    /// copy in it are gone (each announced by `message_remove`).
    pub fn delete_mailbox(&self, key: &str) -> Result<(), ProviderError> {
        self.change(|s| {
            let Some(mb) = s.mailbox(key) else {
                return (Err(ProviderError::not_found("Mailbox not found.")), false);
            };
            if mb.role.is_some() {
                return (
                    Err(ProviderError::permanent(
                        "System mailboxes cannot be deleted.",
                    )),
                    false,
                );
            }
            let members: Vec<u32> = s
                .rows()
                .filter(|r| r.mailbox_keys.iter().any(|k| k == key))
                .map(|r| r.row)
                .collect();
            for row in members {
                match s.model {
                    MailboxModel::Labels => {
                        let label = key.to_owned();
                        s.strip_label(row, &label);
                    }
                    MailboxModel::Folders => s.remove_row(row, false),
                }
            }
            s.mailboxes.retain(|m| m.key != key);
            for child in &mut s.mailboxes {
                if child.parent_key.as_deref() == Some(key) {
                    child.parent_key = None;
                }
            }
            let k = key.to_owned();
            s.append(|seq| LogEntry::MailboxRemove { s: seq, key: k });
            (Ok(()), true)
        })
    }

    /// Folders model: UIDVALIDITY-style reset. Every key in the folder
    /// becomes invalid; the messages reappear under new keys.
    pub fn reset_mailbox(&self, key: &str) -> Result<(), ProviderError> {
        self.change(|s| {
            if s.model != MailboxModel::Folders {
                return (
                    Err(ProviderError::unsupported(
                        "Only folders have a UIDVALIDITY.",
                    )),
                    false,
                );
            }
            let base_count = s.base_count();
            let Some(mb) = s.mailboxes.iter_mut().find(|m| m.key == key) else {
                return (Err(ProviderError::not_found("Mailbox not found.")), false);
            };
            mb.uid_validity += 1;
            mb.uid_next = base_count + 1;
            let in_folder: Vec<_> = s
                .rows()
                .filter(|r| r.mailbox_keys.first().map(String::as_str) == Some(key))
                .collect();
            let k = key.to_owned();
            s.append(|seq| LogEntry::MailboxReset { s: seq, key: k });
            for r in in_folder {
                s.remove_row(r.row, true);
                if let Err(e) = s.copy_row(&r, key) {
                    return (Err(e), true);
                }
            }
            (Ok(()), true)
        })
    }

    /// Every previously issued cursor becomes invalid (history expired).
    pub fn expire_cursors(&self) {
        self.change(|s| {
            s.epoch += 1;
            ((), true)
        });
    }

    /// Every call then fails with category `auth` until restored.
    pub fn revoke_credentials(&self) {
        self.change(|s| {
            s.revoked = true;
            ((), true)
        });
    }

    pub fn restore_credentials(&self) {
        self.change(|s| {
            s.revoked = false;
            ((), true)
        });
    }

    /// Duplicate and/or reorder changes within incremental batches.
    pub fn set_chaos(&self, chaos: Chaos) {
        self.lock().chaos = chaos;
    }

    /* ---------------------------------------------------- durability */

    fn config(&self, s: &State) -> SnapConfig {
        SnapConfig {
            dataset: self.dataset.name().to_owned(),
            persona: self.dataset.persona().map(|p| p.as_str().to_owned()),
            seed: s.seed.id.clone(),
            size: s.base_count(),
            model: s.model,
            omit: s.omit.clone(),
            anchor: s.seed.anchor_ms,
        }
    }

    /// Compact string of everything not re-derivable from the seed.
    pub fn snapshot(&self) -> String {
        let s = self.lock();
        s.snapshot(self.config(&s))
    }

    /// Replaces the mutable state with a snapshot of a server over the same
    /// dataset, seed, size, model and folder layout. The dataset is
    /// re-anchored to the snapshot's anchor, so message times and
    /// previously issued cursors stay valid.
    pub fn restore(&self, snapshot: &str) -> Result<(), SnapshotError> {
        let restored = snapshot::decode(snapshot)?;
        let mut s = self.lock();
        let mut expected = self.config(&s);
        expected.anchor = restored.config.anchor;
        if restored.config != expected {
            return Err(SnapshotError::config());
        }
        let reseeded = if restored.config.anchor == s.seed.anchor_ms {
            None
        } else {
            let seed = Seed::new(&self.dataset, &self.seed, restored.config.anchor)
                .map_err(|_| SnapshotError::config())?;
            if seed.len() != s.base_count() {
                return Err(SnapshotError::config());
            }
            Some(seed)
        };
        s.apply_restored(restored)?;
        if let Some(seed) = reseeded {
            s.seed = seed;
        }
        drop(s);
        self.notify();
        Ok(())
    }

    pub(crate) fn next_live_counter(&self) -> u64 {
        let mut s = self.lock();
        let n = s.live_counter;
        s.live_counter += 1;
        n
    }
}

impl State {
    /// Labels model: drops a label from a row without a log entry (the
    /// `mailbox_remove` announces it).
    fn strip_label(&mut self, row: u32, label: &str) {
        let current = self.row_at(row);
        if let Some(current) = current {
            let keys: Vec<String> = current
                .mailbox_keys
                .into_iter()
                .filter(|k| k != label)
                .collect();
            self.set_mailbox_keys(row, keys);
        }
    }
}
