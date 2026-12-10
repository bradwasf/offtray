//! Server events. Producers record what changed; one flusher task turns
//! everything recorded since its last run into as few events as possible
//! (one `changed` per scope and account, one `sync` per account, summed
//! `new_mail`, the latest state of each outbox item). Events never carry
//! mail content: ids, counts and states only.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use offtray_contracts::domain::{OutboxItem, SyncState};
use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_contracts::ids::{AccountId, ConversationId, OutboxId};
use tokio::sync::{Notify, broadcast};

/// Above this many affected conversations a `changed` event says "refetch
/// the lists" (`conversationIds: null`).
pub(crate) const MAX_EVENT_CONVERSATIONS: usize = 50;

/// What changed, from the producer's point of view.
#[derive(Debug, Clone)]
pub(crate) struct Affected {
    /// `None` once the set grew past [`MAX_EVENT_CONVERSATIONS`].
    ids: Option<BTreeSet<ConversationId>>,
}

impl Default for Affected {
    /// Nothing affected yet.
    fn default() -> Self {
        Self::new()
    }
}

impl Affected {
    pub(crate) fn new() -> Self {
        Self {
            ids: Some(BTreeSet::new()),
        }
    }

    pub(crate) fn all() -> Self {
        Self { ids: None }
    }

    pub(crate) fn add(&mut self, id: &ConversationId) {
        if let Some(set) = &mut self.ids {
            set.insert(id.clone());
            if set.len() > MAX_EVENT_CONVERSATIONS {
                self.ids = None;
            }
        }
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        match &other.ids {
            None => self.ids = None,
            Some(set) => {
                for id in set {
                    self.add(id);
                }
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.as_ref().is_some_and(BTreeSet::is_empty)
    }

    pub(crate) fn ids(&self) -> Option<Vec<ConversationId>> {
        self.ids.as_ref().map(|s| s.iter().cloned().collect())
    }
}

#[derive(Debug, Default)]
struct Pending {
    changed: BTreeMap<(u8, Option<AccountId>), (ChangeScope, Affected)>,
    sync: BTreeMap<AccountId, SyncState>,
    new_mail: BTreeMap<AccountId, u64>,
    outbox: BTreeMap<OutboxId, OutboxItem>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.changed.is_empty()
            && self.sync.is_empty()
            && self.new_mail.is_empty()
            && self.outbox.is_empty()
    }
}

const fn scope_rank(scope: ChangeScope) -> u8 {
    match scope {
        ChangeScope::Conversations => 0,
        ChangeScope::Mailboxes => 1,
        ChangeScope::Accounts => 2,
        ChangeScope::Drafts => 3,
        ChangeScope::Outbox => 4,
        ChangeScope::Preferences => 5,
        ChangeScope::Folders => 6,
    }
}

/// The engine's event bus.
#[derive(Debug)]
pub(crate) struct EventHub {
    tx: broadcast::Sender<ServerEvent>,
    pending: Mutex<Pending>,
    notify: Notify,
}

impl EventHub {
    pub(crate) fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.clamp(16, 4096));
        Self {
            tx,
            pending: Mutex::new(Pending::default()),
            notify: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.tx.subscribe()
    }

    pub(crate) fn changed(
        &self,
        scope: ChangeScope,
        account: Option<&AccountId>,
        affected: &Affected,
    ) {
        if scope == ChangeScope::Conversations && affected.is_empty() {
            return;
        }
        {
            let mut p = self.lock();
            p.changed
                .entry((scope_rank(scope), account.cloned()))
                .or_insert_with(|| (scope, Affected::new()))
                .1
                .merge(affected);
        }
        self.notify.notify_one();
    }

    pub(crate) fn sync(&self, account: &AccountId, state: SyncState) {
        self.lock().sync.insert(account.clone(), state);
        self.notify.notify_one();
    }

    pub(crate) fn new_mail(&self, account: &AccountId, count: u64) {
        if count == 0 {
            return;
        }
        *self.lock().new_mail.entry(account.clone()).or_default() += count;
        self.notify.notify_one();
    }

    /// The item's subject is mail content: it is blanked here (clients
    /// refetch the outbox list); ids, status, times, counts and the
    /// display-safe error remain.
    pub(crate) fn outbox(&self, mut item: OutboxItem) {
        item.subject = String::new();
        self.lock().outbox.insert(item.id.clone(), item);
        self.notify.notify_one();
    }

    /// Drops everything recorded for an account that is being removed.
    pub(crate) fn forget_account(&self, account: &AccountId) {
        let mut p = self.lock();
        p.sync.remove(account);
        p.new_mail.remove(account);
        p.changed.retain(|(_, a), _| a.as_ref() != Some(account));
        p.outbox.retain(|_, item| &item.account_id != account);
    }

    /// Sends everything recorded so far as coalesced events.
    pub(crate) fn flush(&self) {
        let p = std::mem::take(&mut *self.lock());
        if p.is_empty() {
            return;
        }
        for (account_id, sync) in p.sync {
            let _ = self.tx.send(ServerEvent::Sync { account_id, sync });
        }
        for ((_, account_id), (scope, affected)) in p.changed {
            let _ = self.tx.send(ServerEvent::Changed {
                scope,
                account_id,
                conversation_ids: affected.ids(),
            });
        }
        for (account_id, count) in p.new_mail {
            let _ = self.tx.send(ServerEvent::NewMail { account_id, count });
        }
        for (_, item) in p.outbox {
            let _ = self.tx.send(ServerEvent::Outbox { item });
        }
    }

    /// Resolves when something was recorded since the last flush.
    pub(crate) async fn recorded(&self) {
        self.notify.notified().await;
    }
}
