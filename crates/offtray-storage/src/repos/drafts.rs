//! Drafts with optimistic concurrency (revision) and draft attachments.

use offtray_contracts::domain::{
    Draft, DraftAttachment, DraftContent, DraftKind, DraftSyncState, EmailAddress,
};
use offtray_contracts::ids::{
    AccountId, AttachmentId, ConversationId, DraftId, IdentityId, MessageId, OutboxId,
};
use offtray_contracts::validate::Validate;
use rusqlite::{OptionalExtension, Row, params};

use super::{Scope, blobs, in_scope, repo};
use crate::blobs::BlobId;
use crate::error::{Result, StorageError};
use crate::util::{self, enum_str, id_col, opt_id_col, typed_id};

repo!(
    /// Drafts.
    Drafts,
    DraftsMut
);

/// Input of [`DraftsMut::create`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDraft {
    pub account_id: AccountId,
    pub kind: DraftKind,
    pub identity_id: IdentityId,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub subject: String,
    pub body_text: String,
    pub body_html: Option<String>,
    /// Source message of a reply/forward. Must belong to `account_id`.
    pub in_reply_to_message_id: Option<MessageId>,
    /// RFC Message-ID of the source and its References, kept even if the
    /// source row is later removed.
    pub in_reply_to_rfc_id: Option<String>,
    pub references: Vec<String>,
    pub conversation_id: Option<ConversationId>,
}

impl NewDraft {
    /// An empty draft of `kind`.
    pub fn new(account_id: AccountId, kind: DraftKind, identity_id: IdentityId) -> Self {
        Self {
            account_id,
            kind,
            identity_id,
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: String::new(),
            body_text: String::new(),
            body_html: None,
            in_reply_to_message_id: None,
            in_reply_to_rfc_id: None,
            references: Vec::new(),
            conversation_id: None,
        }
    }
}

/// Result of [`DraftsMut::update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftUpdate {
    Updated(Draft),
    /// The stored revision differs; nothing changed. Carries the current draft.
    Conflict(Draft),
    NotFound,
}

/// Threading data and provider key, for building the RFC 5322 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftThreading {
    pub in_reply_to_rfc_id: Option<String>,
    pub references: Vec<String>,
    pub provider_draft_key: Option<String>,
}

const SELECT: &str =
    "SELECT id, account_id, kind, identity_id, to_json, cc_json, bcc_json, subject,
  body_text, body_html, in_reply_to_message_id, conversation_id, revision, sync_state, updated_at,
  in_reply_to_rfc_id, references_json, provider_draft_key, sync_conflict FROM drafts";

struct DraftRow {
    draft: Draft,
    threading: DraftThreading,
}

fn draft_row(r: &Row<'_>) -> rusqlite::Result<DraftRow> {
    Ok(DraftRow {
        draft: Draft {
            id: id_col(r, 0)?,
            account_id: id_col(r, 1)?,
            kind: util::enum_col(r, 2)?,
            identity_id: id_col(r, 3)?,
            to: util::addresses(&r.get::<_, String>(4)?),
            cc: util::addresses(&r.get::<_, String>(5)?),
            bcc: util::addresses(&r.get::<_, String>(6)?),
            subject: r.get(7)?,
            body_text: r.get(8)?,
            body_html: r.get(9)?,
            in_reply_to_message_id: opt_id_col(r, 10)?,
            conversation_id: opt_id_col(r, 11)?,
            revision: util::count(r.get(12)?),
            attachments: Vec::new(),
            sync_state: util::enum_col(r, 13)?,
            updated_at: util::instant(r.get(14)?),
            sync_conflict: r.get::<_, i64>(18)? == 1,
        },
        threading: DraftThreading {
            in_reply_to_rfc_id: r.get(15)?,
            references: util::from_json_or(Some(&r.get::<_, String>(16)?), Vec::new()),
            provider_draft_key: r.get(17)?,
        },
    })
}

fn validate_content(content: &DraftContent) -> Result<()> {
    content
        .validate()
        .map_err(|_| StorageError::Validation("draft content exceeds its limits"))
}

impl Drafts<'_> {
    fn row(&self, id: &DraftId, scope: Scope<'_>) -> Result<Option<DraftRow>> {
        let r = self
            .rx
            .conn
            .prepare_cached(&format!("{SELECT} WHERE id = ?1"))?
            .query_row([id.as_str()], draft_row)
            .optional()?;
        Ok(r.filter(|r| in_scope(scope, r.draft.account_id.as_str())))
    }

    fn with_attachments(&self, mut d: Draft) -> Result<Draft> {
        d.attachments = self
            .attachments_of(d.id.as_str())?
            .into_iter()
            .map(|a| a.0)
            .collect();
        Ok(d)
    }

    fn attachments_of(&self, draft: &str) -> Result<Vec<(DraftAttachment, BlobId)>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id, filename, mime_type, size_bytes, blob_id FROM draft_attachments
             WHERE draft_id = ?1 ORDER BY created_at, id",
        )?;
        let it = stmt.query_map([draft], |r| {
            Ok((
                DraftAttachment {
                    id: id_col(r, 0)?,
                    filename: r.get(1)?,
                    mime_type: r.get(2)?,
                    size_bytes: util::count(r.get(3)?),
                },
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in it {
            let (a, b) = row?;
            out.push((a, BlobId::new(b)?));
        }
        Ok(out)
    }

    pub fn get(&self, id: &DraftId, scope: Scope<'_>) -> Result<Option<Draft>> {
        self.row(id, scope)?
            .map(|r| self.with_attachments(r.draft))
            .transpose()
    }

    /// Drafts of one account or of all, most recently updated first.
    pub fn list(&self, account: Option<&AccountId>) -> Result<Vec<Draft>> {
        let rows: Vec<DraftRow> = {
            let mut stmt = self.rx.conn.prepare_cached(&format!(
                "{SELECT} WHERE (?1 IS NULL OR account_id = ?1) AND send_job_id IS NULL
                 ORDER BY updated_at DESC, id DESC"
            ))?;
            let it = stmt.query_map([account.map(AccountId::as_str)], draft_row)?;
            it.collect::<rusqlite::Result<_>>()?
        };
        rows.into_iter()
            .map(|r| self.with_attachments(r.draft))
            .collect()
    }

    /// The outbox job a draft is queued in, if any (such drafts are hidden
    /// from [`Self::list`] and must not be edited).
    pub fn send_job(&self, id: &DraftId, scope: Scope<'_>) -> Result<Option<OutboxId>> {
        if self.row(id, scope)?.is_none() {
            return Err(StorageError::NotFound("draft"));
        }
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT send_job_id FROM drafts WHERE id = ?1")?
            .query_row([id.as_str()], |r| util::opt_id_col(r, 0))
            .optional()?
            .flatten())
    }

    pub fn threading(&self, id: &DraftId, scope: Scope<'_>) -> Result<Option<DraftThreading>> {
        Ok(self.row(id, scope)?.map(|r| r.threading))
    }

    /// Attachment metadata with blob ids (for building the outgoing message).
    pub fn attachment_blobs(
        &self,
        id: &DraftId,
        scope: Scope<'_>,
    ) -> Result<Vec<(DraftAttachment, BlobId)>> {
        if self.row(id, scope)?.is_none() {
            return Err(StorageError::NotFound("draft"));
        }
        self.attachments_of(id.as_str())
    }
}

impl DraftsMut<'_> {
    fn check_identity(&self, account: &str, identity: &IdentityId) -> Result<()> {
        let ok = self
            .tx
            .conn
            .prepare_cached("SELECT 1 FROM identities WHERE id = ?1 AND account_id = ?2")?
            .exists([identity.as_str(), account])?;
        if ok {
            Ok(())
        } else {
            Err(StorageError::Validation(
                "identity does not belong to the account",
            ))
        }
    }

    pub fn create(&self, input: NewDraft) -> Result<Draft> {
        let c = self.tx.conn;
        if !self.tx.accounts().exists(&input.account_id)? {
            return Err(StorageError::NotFound("account"));
        }
        self.check_identity(input.account_id.as_str(), &input.identity_id)?;
        let mut conversation = input.conversation_id.clone();
        if let Some(src) = &input.in_reply_to_message_id {
            let row: Option<(String, String)> = c
                .prepare_cached("SELECT account_id, conversation_id FROM messages WHERE id = ?1")?
                .query_row([src.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            match row {
                Some((a, conv)) if a == input.account_id.as_str() => {
                    if conversation.is_none() {
                        conversation = Some(
                            ConversationId::new(conv)
                                .map_err(|_| StorageError::Validation("stored id"))?,
                        );
                    }
                }
                _ => return Err(StorageError::NotFound("message")),
            }
        }
        if let Some(conv) = &conversation {
            self.tx
                .conversations()
                .require_in_scope(conv, Some(&input.account_id))?;
        }
        let content = DraftContent {
            identity_id: input.identity_id.clone(),
            to: input.to,
            cc: input.cc,
            bcc: input.bcc,
            subject: input.subject,
            body_text: input.body_text,
            body_html: input.body_html,
        };
        validate_content(&content)?;
        let id: DraftId = typed_id()?;
        c.execute(
            "INSERT INTO drafts (id, account_id, kind, identity_id, to_json, cc_json, bcc_json, subject,
               body_text, body_html, in_reply_to_message_id, in_reply_to_rfc_id, references_json,
               conversation_id, revision, sync_state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 1, 'local', ?15, ?15)",
            params![
                id.as_str(),
                input.account_id.as_str(),
                enum_str(&input.kind),
                content.identity_id.as_str(),
                util::to_json(&content.to)?,
                util::to_json(&content.cc)?,
                util::to_json(&content.bcc)?,
                content.subject,
                content.body_text,
                content.body_html,
                input.in_reply_to_message_id.as_ref().map(MessageId::as_str),
                input.in_reply_to_rfc_id,
                util::to_json(&input.references)?,
                conversation.as_ref().map(ConversationId::as_str),
                self.tx.now
            ],
        )?;
        if let Some(conv) = &conversation {
            self.tx.mark_dirty(conv.as_str());
        }
        self.get(&id, None)?.ok_or(StorageError::NotFound("draft"))
    }

    /// Optimistic concurrency: applies only if the stored revision equals
    /// `expected_revision`, then increments it. A mismatch returns the
    /// current draft as [`DraftUpdate::Conflict`] and changes nothing. A
    /// synced draft becomes `local` again (the engine schedules the provider
    /// save, see [`Self::schedule_push`]); the conflict flag is cleared.
    pub fn update(
        &self,
        id: &DraftId,
        expected_revision: u64,
        content: &DraftContent,
        scope: Scope<'_>,
    ) -> Result<DraftUpdate> {
        validate_content(content)?;
        let Some(cur) = self.row(id, scope)? else {
            return Ok(DraftUpdate::NotFound);
        };
        if cur.draft.revision != expected_revision {
            return Ok(DraftUpdate::Conflict(self.with_attachments(cur.draft)?));
        }
        self.check_identity(cur.draft.account_id.as_str(), &content.identity_id)?;
        let n = self.tx.conn.execute(
            "UPDATE drafts SET identity_id = ?1, to_json = ?2, cc_json = ?3, bcc_json = ?4, subject = ?5,
               body_text = ?6, body_html = ?7, revision = revision + 1,
               sync_state = CASE WHEN sync_state = 'synced' THEN 'local' ELSE sync_state END,
               sync_conflict = 0, updated_at = ?8
             WHERE id = ?9 AND revision = ?10",
            params![
                content.identity_id.as_str(),
                util::to_json(&content.to)?,
                util::to_json(&content.cc)?,
                util::to_json(&content.bcc)?,
                content.subject,
                content.body_text,
                content.body_html,
                self.tx.now,
                id.as_str(),
                util::sql_u64(expected_revision)
            ],
        )?;
        let now = self.get(id, None)?.ok_or(StorageError::NotFound("draft"))?;
        if n != 1 {
            return Ok(DraftUpdate::Conflict(now));
        }
        if let Some(conv) = &cur.draft.conversation_id {
            self.tx.mark_dirty(conv.as_str());
        }
        Ok(DraftUpdate::Updated(now))
    }

    /// Server-side sync bookkeeping; does not change the revision. With
    /// `provider_draft_key = Some(..)` the key is set (or cleared with `Some(None)`).
    #[allow(clippy::option_option)]
    pub fn set_sync_state(
        &self,
        id: &DraftId,
        state: DraftSyncState,
        provider_draft_key: Option<Option<&str>>,
    ) -> Result<()> {
        let cur = self.row(id, None)?.ok_or(StorageError::NotFound("draft"))?;
        self.tx.conn.execute(
            "UPDATE drafts SET sync_state = ?1,
               provider_draft_key = CASE WHEN ?2 = 1 THEN ?3 ELSE provider_draft_key END WHERE id = ?4",
            params![
                enum_str(&state),
                util::bool_int(provider_draft_key.is_some()),
                provider_draft_key.flatten(),
                id.as_str()
            ],
        )?;
        if let Some(conv) = &cur.draft.conversation_id {
            self.tx.mark_dirty(conv.as_str());
        }
        Ok(())
    }

    /// Queue the draft in the outbox job `job` (hidden from the list) or
    /// return it to the drafts (`None`).
    pub fn set_send_job(&self, id: &DraftId, job: Option<&OutboxId>) -> Result<()> {
        let cur = self.row(id, None)?.ok_or(StorageError::NotFound("draft"))?;
        self.tx.conn.execute(
            "UPDATE drafts SET send_job_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![job.map(OutboxId::as_str), self.tx.now, id.as_str()],
        )?;
        if let Some(conv) = &cur.draft.conversation_id {
            self.tx.mark_dirty(conv.as_str());
        }
        Ok(())
    }

    /// Delete the draft; its attachment blobs are deleted after commit.
    pub fn delete(&self, id: &DraftId, scope: Scope<'_>) -> Result<bool> {
        let Some(cur) = self.row(id, scope)? else {
            return Ok(false);
        };
        let blob_ids: Vec<BlobId> = self
            .attachments_of(id.as_str())?
            .into_iter()
            .map(|a| a.1)
            .collect();
        self.tx
            .conn
            .execute("DELETE FROM drafts WHERE id = ?1", [id.as_str()])?;
        for b in &blob_ids {
            blobs::forget(self.tx, b)?;
        }
        if let Some(conv) = &cur.draft.conversation_id {
            self.tx.mark_dirty(conv.as_str());
        }
        Ok(true)
    }

    /// Link an already written blob (same account) as an attachment. Does
    /// not bump the draft revision. See `Store::add_draft_attachment`.
    pub fn add_attachment(
        &self,
        id: &DraftId,
        filename: &str,
        mime_type: &str,
        blob: &BlobId,
        scope: Scope<'_>,
    ) -> Result<DraftAttachment> {
        let cur = self
            .row(id, scope)?
            .ok_or(StorageError::NotFound("draft"))?;
        if filename.chars().count() > 255 || mime_type.chars().count() > 255 {
            return Err(StorageError::Validation("attachment name or type too long"));
        }
        let size = blobs::require_for_account(self.tx, blob, cur.draft.account_id.as_str())?;
        let att: AttachmentId = typed_id()?;
        self.tx.conn.execute(
            "INSERT INTO draft_attachments (id, draft_id, filename, mime_type, size_bytes, blob_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                att.as_str(),
                id.as_str(),
                filename,
                mime_type,
                util::sql_u64(size),
                blob.as_str(),
                self.tx.now
            ],
        )?;
        Ok(DraftAttachment {
            id: att,
            filename: filename.to_owned(),
            mime_type: mime_type.to_owned(),
            size_bytes: size,
        })
    }

    /// Unlink and delete (after commit) one attachment.
    pub fn remove_attachment(
        &self,
        id: &DraftId,
        attachment: &AttachmentId,
        scope: Scope<'_>,
    ) -> Result<bool> {
        if self.row(id, scope)?.is_none() {
            return Err(StorageError::NotFound("draft"));
        }
        let blob: Option<String> = self
            .tx
            .conn
            .prepare_cached(
                "SELECT blob_id FROM draft_attachments WHERE id = ?1 AND draft_id = ?2",
            )?
            .query_row([attachment.as_str(), id.as_str()], |r| r.get(0))
            .optional()?;
        let Some(blob) = blob else {
            return Ok(false);
        };
        self.tx.conn.execute(
            "DELETE FROM draft_attachments WHERE id = ?1",
            [attachment.as_str()],
        )?;
        blobs::forget(self.tx, &BlobId::new(blob)?)?;
        Ok(true)
    }
}

/* ------------------------------------------------------ provider sync (ADR 0019) */

/// Provider-sync bookkeeping of one draft (ADR 0019).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSyncInfo {
    pub id: DraftId,
    pub account_id: AccountId,
    pub conversation_id: Option<ConversationId>,
    pub revision: u64,
    /// The revision the provider copy holds (0: none stored yet).
    pub provider_revision: u64,
    /// Key to pass as `replace_key` / to `delete_draft`.
    pub provider_draft_key: Option<String>,
    /// Random per-draft token of the Message-IDs of stored copies.
    pub provider_token: Option<String>,
    /// Sequence number of the last copy Offtray tried to store.
    pub provider_seq: u64,
    /// Message-ID of the last copy Offtray stored (or imported).
    pub provider_message_id: Option<String>,
    /// Message key of that copy once sync has seen it.
    pub provider_linked_key: Option<String>,
    pub push_after: Option<offtray_contracts::ids::Instant>,
    pub push_attempts: u32,
    pub send_job_id: Option<OutboxId>,
    pub sync_state: DraftSyncState,
    pub sync_conflict: bool,
}

/// A message of the account placed in Drafts (a provider draft).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDraftMessage {
    pub message_id: MessageId,
    pub key: String,
    pub rfc_message_id: Option<String>,
    pub conversation_id: ConversationId,
    pub in_reply_to: Option<String>,
}

/// What the provider delete queue of an account describes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteMarks {
    pub keys: std::collections::BTreeSet<String>,
    pub message_ids: std::collections::BTreeSet<String>,
    pub tokens: std::collections::BTreeSet<String>,
}

/// One row of the provider delete queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDelete {
    pub id: i64,
    pub account_id: AccountId,
    pub provider_key: String,
    pub attempts: u32,
}

const SYNC_SELECT: &str = "SELECT id, account_id, conversation_id, revision, provider_revision,
  provider_draft_key, provider_token, provider_seq, provider_message_id, provider_linked_key,
  push_after, push_attempts, send_job_id, sync_state, sync_conflict FROM drafts";

fn sync_row(r: &Row<'_>) -> rusqlite::Result<DraftSyncInfo> {
    Ok(DraftSyncInfo {
        id: id_col(r, 0)?,
        account_id: id_col(r, 1)?,
        conversation_id: opt_id_col(r, 2)?,
        revision: util::count(r.get(3)?),
        provider_revision: util::count(r.get(4)?),
        provider_draft_key: r.get(5)?,
        provider_token: r.get(6)?,
        provider_seq: util::count(r.get(7)?),
        provider_message_id: r.get(8)?,
        provider_linked_key: r.get(9)?,
        push_after: util::opt_instant(r.get(10)?),
        push_attempts: u32::try_from(r.get::<_, i64>(11)?).unwrap_or(u32::MAX),
        send_job_id: opt_id_col(r, 12)?,
        sync_state: util::enum_col(r, 13)?,
        sync_conflict: r.get::<_, i64>(14)? == 1,
    })
}

impl Drafts<'_> {
    /// Sync bookkeeping of one draft (no scope: engine-internal).
    pub fn sync_info(&self, id: &DraftId) -> Result<Option<DraftSyncInfo>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!("{SYNC_SELECT} WHERE id = ?1"))?
            .query_row([id.as_str()], sync_row)
            .optional()?)
    }

    /// Sync bookkeeping of every draft of `account`.
    pub fn sync_infos(&self, account: &AccountId) -> Result<Vec<DraftSyncInfo>> {
        let mut stmt = self.rx.conn.prepare_cached(&format!(
            "{SYNC_SELECT} WHERE account_id = ?1 ORDER BY created_at, id"
        ))?;
        let it = stmt.query_map([account.as_str()], sync_row)?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// Drafts of `account` whose provider save is due at `now`, earliest first.
    pub fn due_pushes(
        &self,
        account: &AccountId,
        now: offtray_contracts::ids::Instant,
        limit: u32,
    ) -> Result<Vec<DraftId>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id FROM drafts INDEXED BY drafts_push_due
             WHERE push_after IS NOT NULL AND push_after <= ?1 AND account_id = ?2
               AND send_job_id IS NULL
             ORDER BY push_after, id LIMIT ?3",
        )?;
        let it = stmt.query_map(
            params![now.as_millis(), account.as_str(), i64::from(limit)],
            |r| id_col(r, 0),
        )?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// The earliest scheduled provider save of `account`.
    pub fn next_push_at(
        &self,
        account: &AccountId,
    ) -> Result<Option<offtray_contracts::ids::Instant>> {
        let v: Option<i64> = self.rx.conn.query_row(
            "SELECT min(push_after) FROM drafts
             WHERE push_after IS NOT NULL AND account_id = ?1 AND send_job_id IS NULL",
            [account.as_str()],
            |r| r.get(0),
        )?;
        Ok(util::opt_instant(v))
    }

    /// Messages of `account` placed in Drafts, oldest first, at most `limit`.
    pub fn provider_draft_messages(
        &self,
        account: &AccountId,
        limit: u32,
    ) -> Result<Vec<ProviderDraftMessage>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id, provider_key, rfc_message_id, conversation_id, in_reply_to FROM messages
             WHERE account_id = ?1 AND placement = 'drafts'
             ORDER BY received_at, pk LIMIT ?2",
        )?;
        let it = stmt.query_map(params![account.as_str(), i64::from(limit)], |r| {
            Ok(ProviderDraftMessage {
                message_id: id_col(r, 0)?,
                key: r.get(1)?,
                rfc_message_id: r.get(2)?,
                conversation_id: id_col(r, 3)?,
                in_reply_to: r.get(4)?,
            })
        })?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// Pending provider deletes of `account` due at `now`.
    pub fn due_provider_deletes(
        &self,
        account: &AccountId,
        now: offtray_contracts::ids::Instant,
        limit: u32,
    ) -> Result<Vec<ProviderDelete>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id, account_id, provider_key, attempts FROM draft_provider_deletes
             WHERE state = 'pending' AND account_id = ?1 AND next_attempt_at <= ?2
             ORDER BY next_attempt_at, id LIMIT ?3",
        )?;
        let it = stmt.query_map(
            params![account.as_str(), now.as_millis(), i64::from(limit)],
            |r| {
                Ok(ProviderDelete {
                    id: r.get(0)?,
                    account_id: id_col(r, 1)?,
                    provider_key: r.get(2)?,
                    attempts: u32::try_from(r.get::<_, i64>(3)?).unwrap_or(u32::MAX),
                })
            },
        )?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// The earliest pending provider delete of `account`.
    pub fn next_provider_delete_at(
        &self,
        account: &AccountId,
    ) -> Result<Option<offtray_contracts::ids::Instant>> {
        let v: Option<i64> = self.rx.conn.query_row(
            "SELECT min(next_attempt_at) FROM draft_provider_deletes
             WHERE state = 'pending' AND account_id = ?1",
            [account.as_str()],
            |r| r.get(0),
        )?;
        Ok(util::opt_instant(v))
    }

    /// Keys, Message-IDs and tokens in the delete queue of `account` (any
    /// state): copies they describe are never imported.
    pub fn provider_delete_marks(&self, account: &AccountId) -> Result<DeleteMarks> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT provider_key, rfc_message_id, provider_token FROM draft_provider_deletes
             WHERE account_id = ?1",
        )?;
        let mut marks = DeleteMarks::default();
        for row in stmt.query_map([account.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })? {
            let (k, m, t) = row?;
            marks.keys.insert(k);
            marks.message_ids.extend(m);
            marks.tokens.extend(t);
        }
        Ok(marks)
    }

    /// Whether a pending provider delete exists for `key`.
    pub fn provider_delete_pending(&self, account: &AccountId, key: &str) -> Result<bool> {
        Ok(self
            .rx
            .conn
            .prepare_cached(
                "SELECT 1 FROM draft_provider_deletes
                 WHERE account_id = ?1 AND provider_key = ?2 AND state = 'pending'",
            )?
            .exists([account.as_str(), key])?)
    }
}

impl DraftsMut<'_> {
    fn sync_required(&self, id: &DraftId) -> Result<DraftSyncInfo> {
        self.sync_info(id)?.ok_or(StorageError::NotFound("draft"))
    }

    fn dirty(&self, info: &DraftSyncInfo) {
        if let Some(c) = &info.conversation_id {
            self.tx.mark_dirty(c.as_str());
        }
    }

    /// Marks the conversation of the account's message `key` for recount.
    fn dirty_key(&self, account: &str, key: &str) -> Result<()> {
        let conv: Option<String> = self
            .tx
            .conn
            .prepare_cached(
                "SELECT conversation_id FROM messages WHERE account_id = ?1 AND provider_key = ?2",
            )?
            .query_row([account, key], |r| r.get(0))
            .optional()?;
        if let Some(c) = conv {
            self.tx.mark_dirty(&c);
        }
        Ok(())
    }

    /// Schedules the provider save (debounce): at `after`, but never later
    /// than the deadline set by the first unsaved edit. Marks it `syncing`.
    pub fn schedule_push(
        &self,
        id: &DraftId,
        after: offtray_contracts::ids::Instant,
        deadline: offtray_contracts::ids::Instant,
    ) -> Result<()> {
        let info = self.sync_required(id)?;
        self.tx.conn.execute(
            "UPDATE drafts SET
               push_after = min(?1, coalesce(push_deadline, ?2)),
               push_deadline = coalesce(push_deadline, ?2),
               sync_state = 'syncing'
             WHERE id = ?3",
            params![after.as_millis(), deadline.as_millis(), id.as_str()],
        )?;
        self.dirty(&info);
        Ok(())
    }

    /// Before the provider call: records the token, the sequence number and
    /// the Message-ID of the copy about to be stored, forgets the linked
    /// copy (a new one is expected) and clears the schedule. Applies only
    /// while the draft is still at `revision`; returns whether it did.
    pub fn begin_push(
        &self,
        id: &DraftId,
        revision: u64,
        token: &str,
        seq: u64,
        message_id: &str,
    ) -> Result<bool> {
        let n = self.tx.conn.execute(
            "UPDATE drafts SET provider_token = ?1, provider_seq = ?2, provider_message_id = ?3,
               provider_linked_key = NULL, push_after = NULL, push_deadline = NULL,
               sync_state = 'syncing'
             WHERE id = ?4 AND revision = ?5 AND send_job_id IS NULL",
            params![
                token,
                util::sql_u64(seq),
                message_id,
                id.as_str(),
                util::sql_u64(revision)
            ],
        )?;
        Ok(n == 1)
    }

    /// After the provider stored revision `pushed`: records its key.
    /// `synced` unless the draft changed meanwhile (then a save is scheduled).
    pub fn finish_push(&self, id: &DraftId, pushed: u64, key: &str) -> Result<()> {
        let info = self.sync_required(id)?;
        // A stale key elsewhere (another draft) would break the unique index.
        self.tx.conn.execute(
            "UPDATE drafts SET provider_draft_key = NULL
             WHERE account_id = ?1 AND provider_draft_key = ?2 AND id <> ?3",
            params![info.account_id.as_str(), key, id.as_str()],
        )?;
        self.tx.conn.execute(
            "UPDATE drafts SET provider_draft_key = ?1, provider_revision = ?2, push_attempts = 0,
               sync_state = CASE WHEN revision = ?2 THEN 'synced'
                                 WHEN push_after IS NULL THEN 'local' ELSE 'syncing' END
             WHERE id = ?3",
            params![key, util::sql_u64(pushed), id.as_str()],
        )?;
        self.dirty(&info);
        Ok(())
    }

    /// A provider save failed: `error`, retried at `retry_at` (or at the
    /// next edit when `None`). An edit made meanwhile keeps its schedule.
    pub fn fail_push(
        &self,
        id: &DraftId,
        retry_at: Option<offtray_contracts::ids::Instant>,
    ) -> Result<()> {
        let info = self.sync_required(id)?;
        self.tx.conn.execute(
            "UPDATE drafts SET sync_state = 'error', push_attempts = push_attempts + 1,
               push_after = CASE WHEN push_after IS NOT NULL THEN push_after ELSE ?1 END,
               push_deadline = CASE WHEN push_after IS NOT NULL THEN push_deadline ELSE NULL END
             WHERE id = ?2",
            params![
                retry_at.map(offtray_contracts::ids::Instant::as_millis),
                id.as_str()
            ],
        )?;
        self.dirty(&info);
        Ok(())
    }

    /// The account cannot keep drafts at the provider: local only.
    pub fn stop_push(&self, id: &DraftId) -> Result<()> {
        let info = self.sync_required(id)?;
        self.tx.conn.execute(
            "UPDATE drafts SET sync_state = 'local', push_after = NULL, push_deadline = NULL,
               push_attempts = 0 WHERE id = ?1",
            [id.as_str()],
        )?;
        self.dirty(&info);
        Ok(())
    }

    /// Sync saw the provider copy: link it. `key` replaces the provider
    /// draft key when given.
    pub fn link_copy(&self, id: &DraftId, linked_key: &str, key: Option<&str>) -> Result<()> {
        let info = self.sync_required(id)?;
        if let Some(k) = key {
            self.tx.conn.execute(
                "UPDATE drafts SET provider_draft_key = NULL
                 WHERE account_id = ?1 AND provider_draft_key = ?2 AND id <> ?3",
                params![info.account_id.as_str(), k, id.as_str()],
            )?;
        }
        self.tx.conn.execute(
            "UPDATE drafts SET provider_linked_key = ?1,
               provider_draft_key = coalesce(?2, provider_draft_key) WHERE id = ?3",
            params![linked_key, key, id.as_str()],
        )?;
        self.dirty(&info);
        self.dirty_key(info.account_id.as_str(), linked_key)
    }

    /// After a copy was linked: `synced` when nothing is waiting to be saved
    /// (a save whose answer was lost turned out to be stored).
    pub fn confirm_synced(&self, id: &DraftId) -> Result<()> {
        let info = self.sync_required(id)?;
        let n = self.tx.conn.execute(
            "UPDATE drafts SET sync_state = 'synced'
             WHERE id = ?1 AND revision = provider_revision AND push_after IS NULL
               AND sync_state <> 'synced'",
            [id.as_str()],
        )?;
        if n > 0 {
            self.dirty(&info);
        }
        Ok(())
    }

    /// Forgets the provider copy (deleted elsewhere, or kept as the other
    /// side of a conflict). The draft gets `token` for its next copies and
    /// is saved again as a new provider draft at `push_at`.
    pub fn detach_provider(
        &self,
        id: &DraftId,
        token: &str,
        conflict: bool,
        push_at: offtray_contracts::ids::Instant,
    ) -> Result<()> {
        let info = self.sync_required(id)?;
        self.tx.conn.execute(
            "UPDATE drafts SET provider_draft_key = NULL, provider_linked_key = NULL,
               provider_message_id = NULL, provider_token = ?1, provider_seq = 0,
               provider_revision = 0, push_after = ?2, push_deadline = ?2, push_attempts = 0,
               sync_state = 'syncing',
               sync_conflict = CASE WHEN ?3 = 1 THEN 1 ELSE sync_conflict END
             WHERE id = ?4",
            params![
                token,
                push_at.as_millis(),
                util::bool_int(conflict),
                id.as_str()
            ],
        )?;
        self.dirty(&info);
        Ok(())
    }

    /// The provider copy was edited elsewhere and the draft had no unsaved
    /// edits: take its content (new revision, `synced`).
    pub fn adopt_provider(
        &self,
        id: &DraftId,
        content: &DraftContent,
        linked_key: &str,
        key: Option<&str>,
        message_id: Option<&str>,
    ) -> Result<Draft> {
        validate_content(content)?;
        let info = self.sync_required(id)?;
        self.check_identity(info.account_id.as_str(), &content.identity_id)?;
        if let Some(k) = key {
            self.tx.conn.execute(
                "UPDATE drafts SET provider_draft_key = NULL
                 WHERE account_id = ?1 AND provider_draft_key = ?2 AND id <> ?3",
                params![info.account_id.as_str(), k, id.as_str()],
            )?;
        }
        self.tx.conn.execute(
            "UPDATE drafts SET identity_id = ?1, to_json = ?2, cc_json = ?3, bcc_json = ?4,
               subject = ?5, body_text = ?6, body_html = ?7, revision = revision + 1,
               provider_revision = revision + 1, provider_linked_key = ?8,
               provider_draft_key = coalesce(?9, provider_draft_key),
               provider_message_id = ?10, sync_state = 'synced', push_after = NULL,
               push_deadline = NULL, push_attempts = 0, updated_at = ?11
             WHERE id = ?12",
            params![
                content.identity_id.as_str(),
                util::to_json(&content.to)?,
                util::to_json(&content.cc)?,
                util::to_json(&content.bcc)?,
                content.subject,
                content.body_text,
                content.body_html,
                linked_key,
                key,
                message_id,
                self.tx.now,
                id.as_str()
            ],
        )?;
        self.dirty(&info);
        self.dirty_key(info.account_id.as_str(), linked_key)?;
        self.get(id, None)?.ok_or(StorageError::NotFound("draft"))
    }

    /// A provider draft made elsewhere becomes a local draft tied to its
    /// copy (`synced`). `conflict` marks it as the other side of a conflict.
    pub fn import(
        &self,
        input: NewDraft,
        key: &str,
        message_id: Option<&str>,
        token: &str,
        conflict: bool,
    ) -> Result<Draft> {
        let account = input.account_id.clone();
        let created = self.create(input)?;
        self.tx.conn.execute(
            "UPDATE drafts SET provider_draft_key = NULL
             WHERE account_id = ?1 AND provider_draft_key = ?2",
            params![account.as_str(), key],
        )?;
        self.tx.conn.execute(
            "UPDATE drafts SET provider_draft_key = ?1, provider_linked_key = ?1,
               provider_message_id = ?2, provider_token = ?3, provider_revision = revision,
               sync_state = 'synced', sync_conflict = ?4 WHERE id = ?5",
            params![
                key,
                message_id,
                token,
                util::bool_int(conflict),
                created.id.as_str()
            ],
        )?;
        self.dirty_key(account.as_str(), key)?;
        if let Some(c) = &created.conversation_id {
            self.tx.mark_dirty(c.as_str());
        }
        self.get(&created.id, None)?
            .ok_or(StorageError::NotFound("draft"))
    }

    /// Queues the deletion of provider draft `key` (once per key). Copies
    /// carrying `rfc_message_id` or a Message-ID with `token` are not
    /// imported again.
    pub fn enqueue_provider_delete(
        &self,
        account: &AccountId,
        key: &str,
        rfc_message_id: Option<&str>,
        token: Option<&str>,
    ) -> Result<()> {
        self.tx.conn.execute(
            "INSERT INTO draft_provider_deletes
               (account_id, provider_key, rfc_message_id, provider_token, state, attempts,
                next_attempt_at, created_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', 0, ?5, ?5)
             ON CONFLICT (account_id, provider_key) DO NOTHING",
            params![account.as_str(), key, rfc_message_id, token, self.tx.now],
        )?;
        self.dirty_key(account.as_str(), key)
    }

    /// The provider delete ended: `done`, or `failed` (given up).
    pub fn finish_provider_delete(&self, id: i64, done: bool) -> Result<()> {
        self.tx.conn.execute(
            "UPDATE draft_provider_deletes SET state = ?1, attempts = attempts + 1, finished_at = ?2
             WHERE id = ?3",
            params![if done { "done" } else { "failed" }, self.tx.now, id],
        )?;
        Ok(())
    }

    /// The provider delete failed transiently: retry at `at`.
    pub fn retry_provider_delete(
        &self,
        id: i64,
        at: offtray_contracts::ids::Instant,
    ) -> Result<()> {
        self.tx.conn.execute(
            "UPDATE draft_provider_deletes SET attempts = attempts + 1, next_attempt_at = ?1
             WHERE id = ?2",
            params![at.as_millis(), id],
        )?;
        Ok(())
    }

    /// Forgets finished deletes older than `before`.
    pub fn prune_provider_deletes(&self, before: offtray_contracts::ids::Instant) -> Result<usize> {
        Ok(self.tx.conn.execute(
            "DELETE FROM draft_provider_deletes WHERE state <> 'pending' AND finished_at < ?1",
            [before.as_millis()],
        )?)
    }

    /// Deletes the draft and queues the deletion of its provider copies
    /// (discard, or after sending). Returns whether it existed.
    pub fn discard(&self, id: &DraftId, scope: Scope<'_>) -> Result<bool> {
        if self.row(id, scope)?.is_none() {
            return Ok(false);
        }
        let info = self.sync_required(id)?;
        let mut keys: Vec<&str> = Vec::new();
        keys.extend(info.provider_draft_key.as_deref());
        if let Some(l) = info.provider_linked_key.as_deref()
            && !keys.contains(&l)
        {
            keys.push(l);
        }
        for k in keys {
            self.enqueue_provider_delete(
                &info.account_id,
                k,
                info.provider_message_id.as_deref(),
                info.provider_token.as_deref(),
            )?;
        }
        if let Some(token) = info.provider_token.as_deref() {
            // Copies whose save was never confirmed carry only the token:
            // remember it so they are deleted, not imported.
            self.tx.conn.execute(
                "INSERT INTO draft_provider_deletes
                   (account_id, provider_key, rfc_message_id, provider_token, state, attempts,
                    next_attempt_at, created_at, finished_at)
                 VALUES (?1, ?2, NULL, ?3, 'done', 0, ?4, ?4, ?4)
                 ON CONFLICT (account_id, provider_key) DO NOTHING",
                params![
                    info.account_id.as_str(),
                    format!("token:{token}"),
                    token,
                    self.tx.now
                ],
            )?;
        }
        self.delete(id, scope)
    }
}
