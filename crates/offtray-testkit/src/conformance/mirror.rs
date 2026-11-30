//! A minimal client-side mirror that applies [`SyncChange`]s the way the
//! engine must, so tests assert on resulting state rather than on one
//! adapter's particular change encoding, plus helpers that pull batches.

use std::collections::BTreeMap;

use offtray_contracts::Instant;
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    CancellationToken, ProviderAdapter, ProviderError, ProviderMailbox, ProviderMessage, SyncBatch,
    SyncChange, SyncRequest,
};

/// Messages and mailboxes as the engine would hold them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mirror {
    pub messages: BTreeMap<String, ProviderMessage>,
    pub mailboxes: BTreeMap<String, ProviderMailbox>,
    /// Cursor of the last applied batch.
    pub cursor: Option<String>,
}

impl Mirror {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, change: &SyncChange) {
        match change {
            SyncChange::MailboxUpsert { mailbox } => {
                self.mailboxes.insert(mailbox.key.clone(), mailbox.clone());
            }
            SyncChange::MailboxRemove { mailbox_key } => {
                self.mailboxes.remove(mailbox_key);
                for m in self.messages.values_mut() {
                    m.mailbox_keys.retain(|k| k != mailbox_key);
                }
            }
            SyncChange::MailboxReset { mailbox_key } => {
                self.messages
                    .retain(|_, m| !m.mailbox_keys.contains(mailbox_key));
            }
            SyncChange::MessageUpsert { message } => {
                self.messages
                    .insert(message.key.clone(), message.as_ref().clone());
            }
            SyncChange::MessageFlags { key, flags } => {
                if let Some(m) = self.messages.get_mut(key) {
                    m.flags = *flags;
                }
            }
            SyncChange::MessageMailboxes { key, add, remove } => {
                if let Some(m) = self.messages.get_mut(key) {
                    m.mailbox_keys.retain(|k| !remove.contains(k));
                    for k in add {
                        if !m.mailbox_keys.contains(k) {
                            m.mailbox_keys.push(k.clone());
                        }
                    }
                }
            }
            SyncChange::MessageRemove { key } => {
                self.messages.remove(key);
            }
        }
    }

    pub fn apply_batch(&mut self, batch: &SyncBatch) {
        for c in &batch.changes {
            self.apply(c);
        }
        self.cursor = Some(batch.cursor.clone());
    }

    /// Messages (or folder copies) with this Message-ID.
    pub fn by_message_id(&self, message_id: &str) -> Vec<&ProviderMessage> {
        self.messages
            .values()
            .filter(|m| m.headers.message_id.as_deref() == Some(message_id))
            .collect()
    }

    pub fn role_key(&self, role: MailboxRole) -> Option<String> {
        self.mailboxes
            .values()
            .find(|m| m.role == Some(role))
            .map(|m| m.key.clone())
    }

    pub fn mailbox_key_by_name(&self, name: &str) -> Option<String> {
        self.mailboxes
            .values()
            .find(|m| m.name == name)
            .map(|m| m.key.clone())
    }

    /// True when some copy of the message is in the mailbox with `role`.
    pub fn in_role(&self, message_id: &str, role: MailboxRole) -> bool {
        self.role_key(role).is_some_and(|key| {
            self.by_message_id(message_id)
                .iter()
                .any(|m| m.mailbox_keys.contains(&key))
        })
    }
}

/// Batches pulled by one run.
#[derive(Debug, Clone, Default)]
pub struct SyncRun {
    pub batches: Vec<SyncBatch>,
}

impl SyncRun {
    pub fn changes(&self) -> impl Iterator<Item = &SyncChange> {
        self.batches.iter().flat_map(|b| b.changes.iter())
    }

    /// Message-IDs of every `message_upsert`, in order.
    pub fn upsert_ids(&self) -> Vec<String> {
        upsert_ids(&self.batches)
    }
}

/// Message-IDs of every `message_upsert` in `batches`, in order.
pub fn upsert_ids(batches: &[SyncBatch]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|b| b.changes.iter())
        .filter_map(|c| match c {
            SyncChange::MessageUpsert { message } => {
                Some(message.headers.message_id.clone().unwrap_or_default())
            }
            _ => None,
        })
        .collect()
}

/// Upper bound on batches per run, so a broken `more` cannot loop forever.
pub const MAX_BATCHES_PER_RUN: usize = 200_000;

/// Pulls batches from `cursor` until `more` is false, without applying them.
pub async fn pull_all(
    adapter: &dyn ProviderAdapter,
    cursor: Option<String>,
    batch_size: usize,
    since: Option<Instant>,
    cancel: &CancellationToken,
) -> Result<Vec<SyncBatch>, ProviderError> {
    let mut batches = Vec::new();
    let mut cursor = cursor;
    loop {
        let batch = adapter
            .sync(
                SyncRequest {
                    cursor: cursor.clone(),
                    since,
                    batch_size,
                },
                cancel,
            )
            .await?;
        cursor = Some(batch.cursor.clone());
        let more = batch.more;
        batches.push(batch);
        if !more {
            return Ok(batches);
        }
        if batches.len() >= MAX_BATCHES_PER_RUN {
            return Err(ProviderError::permanent(
                "adapter kept reporting more batches (runaway sync)",
            ));
        }
    }
}

/// Pulls from `cursor` until caught up, applying every batch to `mirror`.
pub async fn run_sync_from(
    adapter: &dyn ProviderAdapter,
    mirror: &mut Mirror,
    cursor: Option<String>,
    batch_size: usize,
    since: Option<Instant>,
    cancel: &CancellationToken,
) -> Result<SyncRun, ProviderError> {
    let batches = pull_all(adapter, cursor, batch_size, since, cancel).await?;
    for b in &batches {
        mirror.apply_batch(b);
    }
    Ok(SyncRun { batches })
}

/// Pulls from the mirror's own cursor until caught up.
pub async fn run_sync(
    adapter: &dyn ProviderAdapter,
    mirror: &mut Mirror,
    batch_size: usize,
    cancel: &CancellationToken,
) -> Result<SyncRun, ProviderError> {
    let cursor = mirror.cursor.clone();
    run_sync_from(adapter, mirror, cursor, batch_size, None, cancel).await
}
