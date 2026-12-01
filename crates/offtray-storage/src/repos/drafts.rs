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
  in_reply_to_rfc_id, references_json, provider_draft_key FROM drafts";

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
    /// synced draft becomes `local` again.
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
               updated_at = ?8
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
