//! Transaction contexts handed to closures on the blocking side.
//!
//! - [`Rx`]: a read snapshot (one deferred read transaction on a pooled
//!   reader connection). Repositories expose their read methods on it.
//! - [`Tx`]: the single write transaction (`BEGIN IMMEDIATE` on the writer
//!   connection). It dereferences to [`Rx`], so every read method also works
//!   inside a write and sees its uncommitted changes. Conversation aggregates
//!   touched inside are recomputed just before COMMIT; blob files released
//!   inside are deleted only after a successful COMMIT.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::Deref;

use offtray_contracts::Instant;
use rusqlite::Connection;

use crate::blobs::BlobId;
use crate::error::{Result, StorageError};
use crate::repos::{
    accounts, ai_settings, auth, blobs as blob_repo, conversations, correspondents, drafts,
    folders, mailboxes, messages, push, queues, search, settings, snoozes, sync,
};
use crate::util;

/// A read snapshot. Obtain one with `Store::read`.
pub struct Rx<'c> {
    pub(crate) conn: &'c Connection,
    pub(crate) now: i64,
}

impl std::fmt::Debug for Rx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rx")
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl<'c> Rx<'c> {
    pub(crate) fn new(conn: &'c Connection, now: i64) -> Self {
        Self { conn, now }
    }

    /// The clock reading this transaction runs at.
    pub fn now(&self) -> Instant {
        util::instant(self.now)
    }

    pub fn accounts(&self) -> accounts::Accounts<'_> {
        accounts::Accounts { rx: self }
    }
    pub fn mailboxes(&self) -> mailboxes::Mailboxes<'_> {
        mailboxes::Mailboxes { rx: self }
    }
    pub fn messages(&self) -> messages::Messages<'_> {
        messages::Messages { rx: self }
    }
    pub fn conversations(&self) -> conversations::Conversations<'_> {
        conversations::Conversations { rx: self }
    }
    pub fn drafts(&self) -> drafts::Drafts<'_> {
        drafts::Drafts { rx: self }
    }
    pub fn folders(&self) -> folders::Folders<'_> {
        folders::Folders { rx: self }
    }
    pub fn mutations(&self) -> queues::Mutations<'_> {
        queues::Mutations { rx: self }
    }
    pub fn operations(&self) -> queues::Operations<'_> {
        queues::Operations { rx: self }
    }
    pub fn outbox(&self) -> queues::Outbox<'_> {
        queues::Outbox { rx: self }
    }
    pub fn snoozes(&self) -> snoozes::Snoozes<'_> {
        snoozes::Snoozes { rx: self }
    }
    pub fn sync(&self) -> sync::Sync<'_> {
        sync::Sync { rx: self }
    }
    pub fn search(&self) -> search::Search<'_> {
        search::Search { rx: self }
    }
    pub fn correspondents(&self) -> correspondents::Correspondents<'_> {
        correspondents::Correspondents { rx: self }
    }
    pub fn blobs(&self) -> blob_repo::Blobs<'_> {
        blob_repo::Blobs { rx: self }
    }
    pub fn preferences(&self) -> settings::Preferences<'_> {
        settings::Preferences { rx: self }
    }
    pub fn security_events(&self) -> settings::SecurityEvents<'_> {
        settings::SecurityEvents { rx: self }
    }
    pub fn host_config(&self) -> settings::HostConfigRepo<'_> {
        settings::HostConfigRepo { rx: self }
    }
    pub fn ai_settings(&self) -> ai_settings::AiSettingsRepo<'_> {
        ai_settings::AiSettingsRepo { rx: self }
    }
    pub fn adapter_state(&self) -> settings::AdapterState<'_> {
        settings::AdapterState { rx: self }
    }
    pub fn sessions(&self) -> auth::Sessions<'_> {
        auth::Sessions { rx: self }
    }
    pub fn passkeys(&self) -> auth::Passkeys<'_> {
        auth::Passkeys { rx: self }
    }
    pub fn recovery_codes(&self) -> auth::RecoveryCodes<'_> {
        auth::RecoveryCodes { rx: self }
    }
    pub fn one_time_codes(&self) -> auth::OneTimeCodes<'_> {
        auth::OneTimeCodes { rx: self }
    }
    pub fn push_subscriptions(&self) -> push::PushSubscriptions<'_> {
        push::PushSubscriptions { rx: self }
    }
    pub fn push_settings(&self) -> push::PushSettings<'_> {
        push::PushSettings { rx: self }
    }
    pub fn owner(&self) -> auth::Owner<'_> {
        auth::Owner { rx: self }
    }
}

/// The write transaction. Obtain one with `Store::transaction` or
/// `Store::commit_sync_batch`.
pub struct Tx<'c> {
    rx: Rx<'c>,
    dirty: RefCell<BTreeSet<String>>,
    released_blobs: RefCell<Vec<BlobId>>,
    savepoints: Cell<u32>,
}

impl std::fmt::Debug for Tx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tx")
            .field("now", &self.rx.now)
            .finish_non_exhaustive()
    }
}

impl<'c> Deref for Tx<'c> {
    type Target = Rx<'c>;
    fn deref(&self) -> &Rx<'c> {
        &self.rx
    }
}

impl<'c> Tx<'c> {
    pub(crate) fn new(conn: &'c Connection, now: i64) -> Self {
        Self {
            rx: Rx::new(conn, now),
            dirty: RefCell::new(BTreeSet::new()),
            released_blobs: RefCell::new(Vec::new()),
            savepoints: Cell::new(0),
        }
    }

    /// Mark a conversation whose aggregates must be recomputed before COMMIT.
    pub(crate) fn mark_dirty(&self, conversation_id: &str) {
        self.dirty.borrow_mut().insert(conversation_id.to_owned());
    }

    /// Delete this blob's file after COMMIT (never before: a rollback keeps it).
    pub(crate) fn release_blob(&self, id: BlobId) {
        self.released_blobs.borrow_mut().push(id);
    }

    /// Run `f` in a SAVEPOINT: if it fails, its changes are undone and the
    /// error is returned; the surrounding transaction continues.
    pub fn savepoint<T, E, F>(&self, f: F) -> std::result::Result<T, E>
    where
        F: FnOnce(&Tx<'c>) -> std::result::Result<T, E>,
        E: From<StorageError>,
    {
        let depth = self.savepoints.get() + 1;
        self.savepoints.set(depth);
        let name = format!("sp{depth}");
        let released_before = self.released_blobs.borrow().len();
        let result = self
            .conn
            .execute_batch(&format!("SAVEPOINT {name}"))
            .map_err(|e| E::from(e.into()))
            .and_then(|()| f(self));
        let out = match result {
            Ok(v) => self
                .conn
                .execute_batch(&format!("RELEASE {name}"))
                .map(|()| v)
                .map_err(|e| E::from(e.into())),
            Err(e) => {
                let _ = self
                    .conn
                    .execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name}"));
                self.released_blobs.borrow_mut().truncate(released_before);
                Err(e)
            }
        };
        self.savepoints.set(depth - 1);
        out
    }

    /// Recompute dirty conversation aggregates (called before COMMIT).
    pub(crate) fn flush(&self) -> Result<()> {
        for _ in 0..5 {
            let ids: Vec<String> = std::mem::take(&mut *self.dirty.borrow_mut())
                .into_iter()
                .collect();
            if ids.is_empty() {
                break;
            }
            conversations::recompute(self, &ids)?;
        }
        Ok(())
    }

    pub(crate) fn take_released_blobs(&self) -> Vec<BlobId> {
        std::mem::take(&mut *self.released_blobs.borrow_mut())
    }

    pub fn accounts(&self) -> accounts::AccountsMut<'_> {
        accounts::AccountsMut::new(self)
    }
    pub fn mailboxes(&self) -> mailboxes::MailboxesMut<'_> {
        mailboxes::MailboxesMut::new(self)
    }
    pub fn messages(&self) -> messages::MessagesMut<'_> {
        messages::MessagesMut::new(self)
    }
    pub fn conversations(&self) -> conversations::ConversationsMut<'_> {
        conversations::ConversationsMut::new(self)
    }
    pub fn drafts(&self) -> drafts::DraftsMut<'_> {
        drafts::DraftsMut::new(self)
    }
    pub fn folders(&self) -> folders::FoldersMut<'_> {
        folders::FoldersMut::new(self)
    }
    pub fn mutations(&self) -> queues::MutationsMut<'_> {
        queues::MutationsMut::new(self)
    }
    pub fn operations(&self) -> queues::OperationsMut<'_> {
        queues::OperationsMut::new(self)
    }
    pub fn outbox(&self) -> queues::OutboxMut<'_> {
        queues::OutboxMut::new(self)
    }
    pub fn snoozes(&self) -> snoozes::SnoozesMut<'_> {
        snoozes::SnoozesMut::new(self)
    }
    pub fn sync(&self) -> sync::SyncMut<'_> {
        sync::SyncMut::new(self)
    }
    pub fn search(&self) -> search::SearchMut<'_> {
        search::SearchMut::new(self)
    }
    pub fn blobs(&self) -> blob_repo::BlobsMut<'_> {
        blob_repo::BlobsMut::new(self)
    }
    pub fn preferences(&self) -> settings::PreferencesMut<'_> {
        settings::PreferencesMut::new(self)
    }
    pub fn security_events(&self) -> settings::SecurityEventsMut<'_> {
        settings::SecurityEventsMut::new(self)
    }
    pub fn host_config(&self) -> settings::HostConfigMut<'_> {
        settings::HostConfigMut::new(self)
    }
    pub fn ai_settings(&self) -> ai_settings::AiSettingsMut<'_> {
        ai_settings::AiSettingsMut::new(self)
    }
    pub fn adapter_state(&self) -> settings::AdapterStateMut<'_> {
        settings::AdapterStateMut::new(self)
    }
    pub fn sessions(&self) -> auth::SessionsMut<'_> {
        auth::SessionsMut::new(self)
    }
    pub fn passkeys(&self) -> auth::PasskeysMut<'_> {
        auth::PasskeysMut::new(self)
    }
    pub fn recovery_codes(&self) -> auth::RecoveryCodesMut<'_> {
        auth::RecoveryCodesMut::new(self)
    }
    pub fn one_time_codes(&self) -> auth::OneTimeCodesMut<'_> {
        auth::OneTimeCodesMut::new(self)
    }
    pub fn push_subscriptions(&self) -> push::PushSubscriptionsMut<'_> {
        push::PushSubscriptionsMut::new(self)
    }
    pub fn push_settings(&self) -> push::PushSettingsMut<'_> {
        push::PushSettingsMut::new(self)
    }
}
