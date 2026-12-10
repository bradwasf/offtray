//! Messages: provider metadata, mailbox membership, bodies, attachment
//! metadata, raw source, the full-text index and re-keying.

use std::collections::{BTreeSet, HashMap};

use offtray_contracts::domain::{
    AttachmentMeta, AttachmentPreview, BodyState, EmailAddress, MessageSummary,
};
use offtray_contracts::folders::Topic;
use offtray_contracts::ids::{AccountId, AttachmentId, ConversationId, MailboxId, MessageId};
use offtray_contracts::provider::{ProviderMessage, ProviderMessageFlags};
use rusqlite::{OptionalExtension, Row, params};

use super::{PLACEMENT_SQL, Scope, blobs, conversations, correspondents, in_scope, repo};
use crate::blobs::BlobId;
use crate::error::{Result, StorageError};
use crate::tx::{Rx, Tx};
use crate::util::{self, enum_str, id_col, typed_id};

repo!(
    /// Messages, bodies and attachment metadata.
    Messages,
    MessagesMut
);

/// Full-text body cap per message (characters).
pub const MAX_INDEXED_BODY_CHARS: usize = 200_000;
/// At most this many References/In-Reply-To ids of one message are indexed
/// for threading (the first and the most recent ones); the full list is kept.
pub const MAX_INDEXED_REFERENCES: usize = 200;

/// Options of [`MessagesMut::upsert`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpsertOptions {
    /// Assign a new message to this conversation (same account) instead of threading it.
    pub conversation_id: Option<ConversationId>,
    /// Receiving alias, when established reliably.
    pub delivered_to: Option<String>,
    pub body_state: Option<BodyState>,
    /// Topic detected from the headers (ADR 0025). Stored only when the
    /// message is first inserted; a later upsert never changes it.
    pub topic: Option<Topic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertResult {
    pub message_id: MessageId,
    pub conversation_id: ConversationId,
    pub created: bool,
    /// Mailbox keys that matched no known mailbox of the account (ignored).
    pub unknown_mailbox_keys: Vec<String>,
}

/// A parsed body. `html` is the ORIGINAL, UNSANITIZED HTML.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyInput {
    pub text: Option<String>,
    /// Original, unsanitized HTML. Sanitize at read time, in offtray-mail.
    pub html: Option<String>,
    /// Raw header block as text.
    pub raw_headers: Option<String>,
    /// Text to index when it differs from `text` (e.g. derived from HTML-only mail).
    pub search_text: Option<String>,
    pub truncated: bool,
    /// Defaults to `ready`.
    pub body_state: Option<BodyState>,
}

/// A stored body. Never render `unsafe_html`: sanitize it first, then show
/// it only inside the sandboxed reader frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBody {
    pub message_id: MessageId,
    pub text: Option<String>,
    pub unsafe_html: Option<String>,
    pub raw_headers: Option<String>,
    pub truncated: bool,
}

/// Attachment metadata from the parsed MIME structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInput {
    /// Sanitized display filename.
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub inline: bool,
    pub content_id: Option<String>,
    /// MIME part path or provider attachment id, used to fetch the content.
    pub part_ref: String,
    /// The caller's decision.
    pub preview: AttachmentPreview,
    /// Cached content, if stored (a registered blob).
    pub blob_id: Option<BlobId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAttachment {
    pub meta: AttachmentMeta,
    pub account_id: AccountId,
    pub content_id: Option<String>,
    pub part_ref: String,
    pub blob_id: Option<BlobId>,
}

/// Fields derived from the parsed body. `None` keeps a field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::option_option)]
pub struct DerivedPatch {
    pub snippet: Option<String>,
    pub has_attachments: Option<bool>,
    pub body_state: Option<BodyState>,
    pub delivered_to: Option<Option<String>>,
}

/// Optimistic local flag change (before the provider confirms).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalFlags {
    pub unread: Option<bool>,
    pub starred: Option<bool>,
}

/* ------------------------------------------------------------------- rows */

#[derive(Debug)]
struct Existing {
    pk: i64,
    id: String,
    account_id: String,
    conversation_id: String,
    subject: String,
    from_json: Option<String>,
    to_json: String,
    cc_json: String,
    bcc_json: String,
    rfc_message_id: Option<String>,
    raw_blob_id: Option<String>,
    references_json: String,
    in_reply_to: Option<String>,
}

const EXISTING_SELECT: &str =
    "SELECT pk, id, account_id, conversation_id, subject, from_json, to_json,
  cc_json, bcc_json, rfc_message_id, raw_blob_id, references_json, in_reply_to FROM messages";

fn existing(r: &Row<'_>) -> rusqlite::Result<Existing> {
    Ok(Existing {
        pk: r.get(0)?,
        id: r.get(1)?,
        account_id: r.get(2)?,
        conversation_id: r.get(3)?,
        subject: r.get(4)?,
        from_json: r.get(5)?,
        to_json: r.get(6)?,
        cc_json: r.get(7)?,
        bcc_json: r.get(8)?,
        rfc_message_id: r.get(9)?,
        raw_blob_id: r.get(10)?,
        references_json: r.get(11)?,
        in_reply_to: r.get(12)?,
    })
}

fn by_key(rx: &Rx<'_>, account: &str, key: &str) -> Result<Option<Existing>> {
    Ok(rx
        .conn
        .prepare_cached(&format!(
            "{EXISTING_SELECT} WHERE account_id = ?1 AND provider_key = ?2"
        ))?
        .query_row([account, key], existing)
        .optional()?)
}

fn by_id(rx: &Rx<'_>, id: &str, scope: Scope<'_>) -> Result<Option<Existing>> {
    let row = rx
        .conn
        .prepare_cached(&format!("{EXISTING_SELECT} WHERE id = ?1"))?
        .query_row([id], existing)
        .optional()?;
    Ok(row.filter(|r| in_scope(scope, &r.account_id)))
}

const MESSAGE_SELECT: &str = "SELECT m.id, m.account_id, m.conversation_id, m.from_json, m.to_json,
  m.cc_json, m.bcc_json, m.reply_to_json, m.delivered_to, m.subject, m.snippet, m.sent_at,
  m.received_at, m.unread, m.starred, m.answered, m.is_draft, m.has_attachments, m.size_bytes,
  m.body_state, m.topic FROM messages m";

fn message_row(r: &Row<'_>) -> rusqlite::Result<MessageSummary> {
    let from_json: Option<String> = r.get(3)?;
    Ok(MessageSummary {
        id: id_col(r, 0)?,
        account_id: id_col(r, 1)?,
        conversation_id: id_col(r, 2)?,
        from: util::from_json_or(from_json.as_deref(), None),
        to: util::addresses(&r.get::<_, String>(4)?),
        cc: util::addresses(&r.get::<_, String>(5)?),
        bcc: util::addresses(&r.get::<_, String>(6)?),
        reply_to: util::addresses(&r.get::<_, String>(7)?),
        delivered_to: r.get(8)?,
        subject: r.get(9)?,
        snippet: r.get(10)?,
        sent_at: util::opt_instant(r.get(11)?),
        received_at: util::instant(r.get(12)?),
        unread: r.get::<_, i64>(13)? == 1,
        starred: r.get::<_, i64>(14)? == 1,
        answered: r.get::<_, i64>(15)? == 1,
        is_draft: r.get::<_, i64>(16)? == 1,
        has_attachments: r.get::<_, i64>(17)? == 1,
        size_bytes: util::count(r.get(18)?),
        mailbox_ids: Vec::new(),
        attachments: Vec::new(),
        body_state: util::enum_col(r, 19)?,
        // An unknown stored value reads as no topic.
        topic: r
            .get::<_, Option<String>>(20)?
            .as_deref()
            .and_then(Topic::parse),
    })
}

fn attachment_meta(r: &Row<'_>) -> rusqlite::Result<AttachmentMeta> {
    Ok(AttachmentMeta {
        id: id_col(r, 0)?,
        message_id: id_col(r, 1)?,
        filename: r.get(2)?,
        mime_type: r.get(3)?,
        size_bytes: util::count(r.get(4)?),
        inline: r.get::<_, i64>(5)? == 1,
        preview: util::enum_col(r, 6)?,
    })
}

/// Fill memberships and attachments of a list of summaries (two queries).
fn complete_summaries(rx: &Rx<'_>, mut list: Vec<MessageSummary>) -> Result<Vec<MessageSummary>> {
    if list.is_empty() {
        return Ok(list);
    }
    let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
    let json = util::to_json(&ids)?;
    let mut mb: HashMap<String, Vec<MailboxId>> = HashMap::new();
    {
        let mut stmt = rx.conn.prepare_cached(
            "SELECT message_id, mailbox_id FROM message_mailboxes
             WHERE message_id IN (SELECT value FROM json_each(?1)) ORDER BY mailbox_id",
        )?;
        for row in stmt.query_map([&json], |r| {
            Ok((r.get::<_, String>(0)?, id_col::<MailboxId>(r, 1)?))
        })? {
            let (m, b) = row?;
            mb.entry(m).or_default().push(b);
        }
    }
    let mut at: HashMap<String, Vec<AttachmentMeta>> = HashMap::new();
    {
        let mut stmt = rx.conn.prepare_cached(
            "SELECT id, message_id, filename, mime_type, size_bytes, inline, preview FROM attachments
             WHERE message_id IN (SELECT value FROM json_each(?1)) ORDER BY message_id, ordinal",
        )?;
        for row in stmt.query_map([&json], attachment_meta)? {
            let a = row?;
            at.entry(a.message_id.as_str().to_owned())
                .or_default()
                .push(a);
        }
    }
    for m in &mut list {
        m.mailbox_ids = mb.remove(m.id.as_str()).unwrap_or_default();
        m.attachments = at.remove(m.id.as_str()).unwrap_or_default();
    }
    Ok(list)
}

/// Messages of a conversation, oldest first.
pub(crate) fn summaries_of_conversation(
    rx: &Rx<'_>,
    conversation: &str,
) -> Result<Vec<MessageSummary>> {
    let list = {
        let mut stmt = rx.conn.prepare_cached(&format!(
            "{MESSAGE_SELECT} WHERE m.conversation_id = ?1 ORDER BY m.received_at, m.pk"
        ))?;
        let it = stmt.query_map([conversation], message_row)?;
        it.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let copies: HashMap<String, String> = {
        let mut stmt = rx.conn.prepare_cached(
            "SELECT id, copy_of FROM messages WHERE conversation_id = ?1 AND copy_of IS NOT NULL",
        )?;
        let it = stmt.query_map([conversation], |r| Ok((r.get(0)?, r.get(1)?)))?;
        it.collect::<rusqlite::Result<_>>()?
    };
    let list = complete_summaries(rx, list)?;
    Ok(fold_copies(list, &copies))
}

/// One logical message per copy group: folder copies (same message in
/// another folder) are folded into their primary, which gains their
/// mailboxes and shows unread/starred when any copy is.
fn fold_copies(list: Vec<MessageSummary>, copies: &HashMap<String, String>) -> Vec<MessageSummary> {
    if copies.is_empty() {
        return list;
    }
    let present: BTreeSet<String> = list.iter().map(|m| m.id.as_str().to_owned()).collect();
    let mut folded: HashMap<String, Vec<MessageSummary>> = HashMap::new();
    let mut out = Vec::with_capacity(list.len());
    for m in list {
        match copies.get(m.id.as_str()) {
            Some(primary) if present.contains(primary) => {
                folded.entry(primary.clone()).or_default().push(m);
            }
            _ => out.push(m),
        }
    }
    for m in &mut out {
        if let Some(group) = folded.remove(m.id.as_str()) {
            for c in group {
                m.unread |= c.unread;
                m.starred |= c.starred;
                for b in c.mailbox_ids {
                    if !m.mailbox_ids.contains(&b) {
                        m.mailbox_ids.push(b);
                    }
                }
            }
            m.mailbox_ids.sort();
        }
    }
    out
}

impl Messages<'_> {
    pub fn get(&self, id: &MessageId, scope: Scope<'_>) -> Result<Option<MessageSummary>> {
        let m = self
            .rx
            .conn
            .prepare_cached(&format!("{MESSAGE_SELECT} WHERE m.id = ?1"))?
            .query_row([id.as_str()], message_row)
            .optional()?;
        let Some(m) = m.filter(|m| in_scope(scope, m.account_id.as_str())) else {
            return Ok(None);
        };
        Ok(complete_summaries(self.rx, vec![m])?.into_iter().next())
    }

    pub fn id_by_key(&self, account: &AccountId, key: &str) -> Result<Option<MessageId>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT id FROM messages WHERE account_id = ?1 AND provider_key = ?2")?
            .query_row([account.as_str(), key], |r| id_col(r, 0))
            .optional()?)
    }

    /// Account and provider key of a message (for building provider mutations).
    pub fn key_of(&self, id: &MessageId, scope: Scope<'_>) -> Result<Option<(AccountId, String)>> {
        let r: Option<(AccountId, String)> = self
            .rx
            .conn
            .prepare_cached("SELECT account_id, provider_key FROM messages WHERE id = ?1")?
            .query_row([id.as_str()], |r| Ok((id_col(r, 0)?, r.get(1)?)))
            .optional()?;
        Ok(r.filter(|(a, _)| in_scope(scope, a.as_str())))
    }

    /// Provider keys of every message of a conversation, oldest first.
    pub fn keys_of_conversation(
        &self,
        conversation: &ConversationId,
        scope: Scope<'_>,
    ) -> Result<Vec<String>> {
        self.rx
            .conversations()
            .require_in_scope(conversation, scope)?;
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT provider_key FROM messages WHERE conversation_id = ?1 ORDER BY received_at, pk",
        )?;
        let it = stmt.query_map([conversation.as_str()], |r| r.get(0))?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// Mailbox ids of a message.
    pub fn mailbox_ids(&self, id: &MessageId) -> Result<Vec<MailboxId>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT mailbox_id FROM message_mailboxes WHERE message_id = ?1 ORDER BY mailbox_id",
        )?;
        let it = stmt.query_map([id.as_str()], |r| id_col(r, 0))?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// The stored body (original, unsanitized HTML included).
    pub fn body(&self, id: &MessageId, scope: Scope<'_>) -> Result<Option<StoredBody>> {
        if by_id(self.rx, id.as_str(), scope)?.is_none() {
            return Ok(None);
        }
        Ok(self
            .rx
            .conn
            .prepare_cached(
                "SELECT text_body, html_body, raw_headers, truncated FROM message_bodies WHERE message_id = ?1",
            )?
            .query_row([id.as_str()], |r| {
                Ok(StoredBody {
                    message_id: id.clone(),
                    text: r.get(0)?,
                    unsafe_html: r.get(1)?,
                    raw_headers: r.get(2)?,
                    truncated: r.get::<_, i64>(3)? == 1,
                })
            })
            .optional()?)
    }

    pub fn raw_blob_id(&self, id: &MessageId, scope: Scope<'_>) -> Result<Option<BlobId>> {
        by_id(self.rx, id.as_str(), scope)?
            .and_then(|r| r.raw_blob_id)
            .map(BlobId::new)
            .transpose()
    }

    /// Attachment addressed by message and attachment id (both must match,
    /// and the scope).
    pub fn attachment(
        &self,
        message: &MessageId,
        attachment: &AttachmentId,
        scope: Scope<'_>,
    ) -> Result<Option<StoredAttachment>> {
        let row = self
            .rx
            .conn
            .prepare_cached(
                "SELECT a.id, a.message_id, a.filename, a.mime_type, a.size_bytes, a.inline, a.preview,
                        m.account_id, a.content_id, a.part_ref, a.blob_id
                 FROM attachments a JOIN messages m ON m.id = a.message_id
                 WHERE a.id = ?1 AND a.message_id = ?2",
            )?
            .query_row([attachment.as_str(), message.as_str()], |r| {
                Ok((
                    attachment_meta(r)?,
                    id_col::<AccountId>(r, 7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, Option<String>>(10)?,
                ))
            })
            .optional()?;
        let Some((meta, account_id, content_id, part_ref, blob)) =
            row.filter(|r| in_scope(scope, r.1.as_str()))
        else {
            return Ok(None);
        };
        Ok(Some(StoredAttachment {
            meta,
            account_id,
            content_id,
            part_ref,
            blob_id: blob.map(BlobId::new).transpose()?,
        }))
    }
}

/* ------------------------------------------------------------------ writes */

impl MessagesMut<'_> {
    /// Create or replace a message by its provider key (flags, mailbox
    /// membership, headers). Membership is replaced with exactly
    /// `msg.mailbox_keys`. New messages are assigned to
    /// `options.conversation_id` if given, else by provider thread key, else
    /// by RFC Message-ID / In-Reply-To / References (merging conversations
    /// the message bridges), else to a new conversation. Placement and
    /// aggregates are recomputed in the same transaction.
    pub fn upsert(
        &self,
        account: &AccountId,
        msg: &ProviderMessage,
        options: &UpsertOptions,
    ) -> Result<UpsertResult> {
        upsert(self.tx, account, msg, options)
    }

    /// Flags changed at the provider; membership untouched. False if the key is unknown.
    pub fn set_flags(
        &self,
        account: &AccountId,
        key: &str,
        flags: ProviderMessageFlags,
    ) -> Result<bool> {
        let Some(row) = by_key(self.tx, account.as_str(), key)? else {
            return Ok(false);
        };
        self.tx.conn.prepare_cached(
            "UPDATE messages SET unread = ?1, starred = ?2, answered = ?3, is_draft = ?4, updated_at = ?5
             WHERE pk = ?6",
        )?
        .execute(params![
            util::bool_int(!flags.seen),
            util::bool_int(flags.flagged),
            util::bool_int(flags.answered),
            util::bool_int(flags.draft),
            self.tx.now,
            row.pk
        ])?;
        self.tx.mark_dirty(&row.conversation_id);
        Ok(true)
    }

    /// Optimistic local flag change by message id.
    pub fn set_local_flags(
        &self,
        id: &MessageId,
        flags: LocalFlags,
        scope: Scope<'_>,
    ) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        self.tx.conn.execute(
            "UPDATE messages SET unread = coalesce(?1, unread), starred = coalesce(?2, starred),
               updated_at = ?3 WHERE pk = ?4",
            params![
                util::opt_bool(flags.unread),
                util::opt_bool(flags.starred),
                self.tx.now,
                row.pk
            ],
        )?;
        self.tx.mark_dirty(&row.conversation_id);
        Ok(())
    }

    /// Label membership delta (labels providers). False if the key is unknown.
    pub fn apply_mailbox_delta(
        &self,
        account: &AccountId,
        key: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<bool> {
        let Some(row) = by_key(self.tx, account.as_str(), key)? else {
            return Ok(false);
        };
        let current: Vec<String> = {
            let mut stmt = self.tx.conn.prepare_cached(
                "SELECT mb.provider_key FROM message_mailboxes mm JOIN mailboxes mb ON mb.id = mm.mailbox_id
                 WHERE mm.message_id = ?1",
            )?;
            let it = stmt.query_map([row.id.as_str()], |r| r.get(0))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let mut next: BTreeSet<String> = current.into_iter().collect();
        for k in remove {
            next.remove(k);
        }
        for k in add {
            next.insert(k.clone());
        }
        let next: Vec<String> = next.into_iter().collect();
        set_memberships(self.tx, account.as_str(), &row.id, &next)?;
        self.tx.mark_dirty(&row.conversation_id);
        Ok(true)
    }

    /// The message (or this folder copy) no longer exists at the provider.
    pub fn remove(&self, account: &AccountId, key: &str) -> Result<bool> {
        match by_key(self.tx, account.as_str(), key)? {
            Some(row) => {
                remove_row(self.tx, &row)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// A provider move changed the message's key (IMAP MOVE/COPY). The row,
    /// its id, body, attachments and every app-local link (drafts replying
    /// to it, pending mutations, conversation) are kept. A row already
    /// synced at `new_key` is removed first. Optionally replaces the mailbox
    /// membership in the same transaction.
    pub fn rekey(
        &self,
        account: &AccountId,
        old_key: &str,
        new_key: &str,
        mailbox_keys: Option<&[String]>,
    ) -> Result<Option<MessageId>> {
        if new_key.is_empty() {
            return Err(StorageError::Validation("new key is required"));
        }
        let Some(row) = by_key(self.tx, account.as_str(), old_key)? else {
            return Ok(None);
        };
        if new_key != old_key {
            if let Some(dup) = by_key(self.tx, account.as_str(), new_key)? {
                remove_row(self.tx, &dup)?;
            }
            self.tx.conn.execute(
                "UPDATE messages SET provider_key = ?1, updated_at = ?2 WHERE pk = ?3",
                params![new_key, self.tx.now, row.pk],
            )?;
        }
        if let Some(keys) = mailbox_keys {
            set_memberships(self.tx, account.as_str(), &row.id, keys)?;
        }
        self.tx.mark_dirty(&row.conversation_id);
        Ok(Some(
            MessageId::new(row.id).map_err(|_| StorageError::Validation("stored id"))?,
        ))
    }

    /// Move a message to another conversation of the same account (threading correction).
    pub fn move_to_conversation(
        &self,
        id: &MessageId,
        conversation: &ConversationId,
        scope: Scope<'_>,
    ) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        let acct = AccountId::new(row.account_id.clone())
            .map_err(|_| StorageError::Validation("stored id"))?;
        self.tx
            .conversations()
            .require_in_scope(conversation, Some(&acct))?;
        self.tx.conn.execute(
            "UPDATE messages SET conversation_id = ?1 WHERE pk = ?2",
            params![conversation.as_str(), row.pk],
        )?;
        self.tx.mark_dirty(&row.conversation_id);
        self.tx.mark_dirty(conversation.as_str());
        Ok(())
    }

    /// Update fields derived from the parsed body.
    pub fn update_derived(
        &self,
        id: &MessageId,
        patch: &DerivedPatch,
        scope: Scope<'_>,
    ) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        let delivered = patch.delivered_to.clone().flatten();
        self.tx.conn.execute(
            "UPDATE messages SET snippet = coalesce(?1, snippet),
               has_attachments = coalesce(?2, has_attachments),
               body_state = coalesce(?3, body_state),
               delivered_to = CASE WHEN ?4 = 1 THEN ?5 ELSE delivered_to END,
               updated_at = ?6 WHERE pk = ?7",
            params![
                patch.snippet,
                util::opt_bool(patch.has_attachments),
                patch.body_state.map(|b| enum_str(&b)),
                util::bool_int(patch.delivered_to.is_some()),
                delivered,
                self.tx.now,
                row.pk
            ],
        )?;
        self.tx.mark_dirty(&row.conversation_id);
        Ok(())
    }

    /// Attach the raw RFC 5322 source (a registered blob of the same
    /// account). Replaces the previous one, whose file is deleted after commit.
    pub fn set_raw_blob(
        &self,
        id: &MessageId,
        blob: Option<&BlobId>,
        scope: Scope<'_>,
    ) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        if let Some(b) = blob {
            blobs::require_for_account(self.tx, b, &row.account_id)?;
        }
        self.tx.conn.execute(
            "UPDATE messages SET raw_blob_id = ?1 WHERE pk = ?2",
            params![blob.map(BlobId::as_str), row.pk],
        )?;
        if let Some(old) = row.raw_blob_id
            && blob.is_none_or(|b| b.as_str() != old)
            && let Ok(old) = BlobId::new(old)
        {
            blobs::forget(self.tx, &old)?;
        }
        Ok(())
    }

    /// Store the body and update the full-text index in the same transaction.
    pub fn put_body(&self, id: &MessageId, body: &BodyInput, scope: Scope<'_>) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        let search = body
            .search_text
            .as_ref()
            .filter(|s| Some(*s) != body.text.as_ref());
        self.tx.conn.prepare_cached(
            "INSERT INTO message_bodies (message_id, text_body, html_body, raw_headers, search_text, truncated, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (message_id) DO UPDATE SET text_body = excluded.text_body,
               html_body = excluded.html_body, raw_headers = excluded.raw_headers,
               search_text = excluded.search_text, truncated = excluded.truncated,
               updated_at = excluded.updated_at",
        )?
        .execute(params![
            id.as_str(),
            body.text,
            body.html,
            body.raw_headers,
            search,
            util::bool_int(body.truncated),
            self.tx.now
        ])?;
        self.tx
            .conn
            .prepare_cached("UPDATE messages SET body_state = ?1, body_indexed = 1 WHERE pk = ?2")?
            .execute(params![
                enum_str(&body.body_state.unwrap_or(BodyState::Ready)),
                row.pk
            ])?;
        reindex(self.tx, row.pk, &row.id)?;
        self.tx.mark_dirty(&row.conversation_id);
        Ok(())
    }

    /// Remove the stored body (e.g. cache eviction); the message stays
    /// searchable by its headers.
    pub fn delete_body(&self, id: &MessageId, scope: Scope<'_>) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        self.tx.conn.execute(
            "DELETE FROM message_bodies WHERE message_id = ?1",
            [id.as_str()],
        )?;
        self.tx.conn.execute(
            "UPDATE messages SET body_state = 'pending', body_indexed = 0 WHERE pk = ?1",
            [row.pk],
        )?;
        reindex(self.tx, row.pk, &row.id)
    }

    /// Replace the attachment metadata of a message. Blob ids must be
    /// registered blobs of the same account; blobs no longer referenced are
    /// deleted after commit.
    pub fn set_attachments(
        &self,
        id: &MessageId,
        list: &[AttachmentInput],
        scope: Scope<'_>,
    ) -> Result<Vec<AttachmentMeta>> {
        let row = by_id(self.tx, id.as_str(), scope)?.ok_or(StorageError::NotFound("message"))?;
        for a in list {
            if let Some(b) = &a.blob_id {
                blobs::require_for_account(self.tx, b, &row.account_id)?;
            }
        }
        let old: Vec<Option<String>> = {
            let mut stmt = self
                .tx
                .conn
                .prepare_cached("SELECT blob_id FROM attachments WHERE message_id = ?1")?;
            let it = stmt.query_map([id.as_str()], |r| r.get(0))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        self.tx.conn.execute(
            "DELETE FROM attachments WHERE message_id = ?1",
            [id.as_str()],
        )?;
        let keep: BTreeSet<&str> = list
            .iter()
            .filter_map(|a| a.blob_id.as_ref().map(BlobId::as_str))
            .collect();
        for b in old.into_iter().flatten() {
            if !keep.contains(b.as_str())
                && let Ok(b) = BlobId::new(b)
            {
                blobs::forget(self.tx, &b)?;
            }
        }
        let mut insert = self.tx.conn.prepare_cached(
            "INSERT INTO attachments (id, message_id, ordinal, filename, mime_type, size_bytes, inline,
               content_id, part_ref, preview, blob_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for (i, a) in list.iter().enumerate() {
            let att_id: AttachmentId = typed_id()?;
            insert.execute(params![
                att_id.as_str(),
                id.as_str(),
                i64::try_from(i).unwrap_or(i64::MAX),
                a.filename,
                a.mime_type,
                util::sql_u64(a.size_bytes),
                util::bool_int(a.inline),
                a.content_id,
                a.part_ref,
                enum_str(&a.preview),
                a.blob_id.as_ref().map(BlobId::as_str)
            ])?;
        }
        self.tx.conn.execute(
            "UPDATE messages SET has_attachments = ?1 WHERE pk = ?2",
            params![util::bool_int(list.iter().any(|a| !a.inline)), row.pk],
        )?;
        self.tx.mark_dirty(&row.conversation_id);
        let mut stmt = self.tx.conn.prepare_cached(
            "SELECT id, message_id, filename, mime_type, size_bytes, inline, preview
             FROM attachments WHERE message_id = ?1 ORDER BY ordinal",
        )?;
        let it = stmt.query_map([id.as_str()], attachment_meta)?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }
}

/* ---------------------------------------------------------------- internals */

#[allow(clippy::too_many_lines)] // the column list is long, the logic is linear
fn upsert(
    tx: &Tx<'_>,
    account: &AccountId,
    msg: &ProviderMessage,
    options: &UpsertOptions,
) -> Result<UpsertResult> {
    if msg.key.is_empty() {
        return Err(StorageError::Validation("message key is required"));
    }
    if let Some(c) = &options.conversation_id {
        tx.conversations().require_in_scope(c, Some(account))?;
    }
    let found = by_key(tx, account.as_str(), &msg.key)?;
    let conversation_id: String = match (&options.conversation_id, &found) {
        (Some(c), _) => c.as_str().to_owned(),
        (None, Some(e)) => e.conversation_id.clone(),
        (None, None) => assign(tx, account, msg)?.into_inner(),
    };
    let h = &msg.headers;
    let from = h.from.first();
    let from_json = from.map(util::to_json).transpose()?;
    let (from_address, from_domain) = from
        .and_then(|f| super::folders::sender_values(&f.address))
        .map_or((None, None), |(a, d)| (Some(a), d));
    let to_json = util::to_json(&h.to)?;
    let cc_json = util::to_json(&h.cc)?;
    let bcc_json = util::to_json(&h.bcc)?;
    let refs_json = util::to_json(&h.references)?;
    let reply_to_json = util::to_json(&h.reply_to)?;
    let unread = util::bool_int(!msg.flags.seen);
    let has_att = util::opt_bool(msg.has_attachments);
    let body_state = options.body_state.map(|b| enum_str(&b));
    let sent_at = h.date.map(offtray_contracts::Instant::as_millis);
    let size = util::sql_u64(msg.size_bytes);
    let (id, pk, created) = if let Some(e) = &found {
        tx.conn
            .prepare_cached(
                "UPDATE messages SET conversation_id = ?1, provider_thread_key = ?2,
               rfc_message_id = ?3, in_reply_to = ?4, references_json = ?5,
               subject = ?6, from_json = ?7, to_json = ?8, cc_json = ?9, bcc_json = ?10,
               reply_to_json = ?11, delivered_to = coalesce(?12, delivered_to),
               snippet = coalesce(?13, snippet), sent_at = ?14, received_at = ?15,
               unread = ?16, starred = ?17, answered = ?18, is_draft = ?19,
               size_bytes = ?20, has_attachments = coalesce(?21, has_attachments),
               body_state = coalesce(?22, body_state), updated_at = ?23,
               from_address = ?25, from_domain = ?26
             WHERE pk = ?24",
            )?
            .execute(params![
                conversation_id,
                msg.thread_key,
                h.message_id,
                h.in_reply_to,
                refs_json,
                h.subject,
                from_json,
                to_json,
                cc_json,
                bcc_json,
                reply_to_json,
                options.delivered_to,
                msg.snippet,
                sent_at,
                msg.received_at.as_millis(),
                unread,
                util::bool_int(msg.flags.flagged),
                util::bool_int(msg.flags.answered),
                util::bool_int(msg.flags.draft),
                size,
                has_att,
                body_state,
                tx.now,
                e.pk,
                from_address,
                from_domain
            ])?;
        if e.conversation_id != conversation_id {
            tx.mark_dirty(&e.conversation_id);
        }
        (e.id.clone(), e.pk, false)
    } else {
        let id: MessageId = typed_id()?;
        tx.conn.prepare_cached(
            "INSERT INTO messages (id, account_id, conversation_id, provider_key, provider_thread_key,
               rfc_message_id, in_reply_to, references_json, subject, from_json, to_json, cc_json,
               bcc_json, reply_to_json, delivered_to, snippet, sent_at, received_at, unread, starred,
               answered, is_draft, size_bytes, has_attachments, body_state, created_at, updated_at,
               from_address, from_domain, topic)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
               coalesce(?16, ''), ?17, ?18, ?19, ?20, ?21, ?22, ?23, coalesce(?24, 0),
               coalesce(?25, 'pending'), ?26, ?26, ?27, ?28, ?29)",
        )?
        .execute(params![
            id.as_str(),
            account.as_str(),
            conversation_id,
            msg.key,
            msg.thread_key,
            h.message_id,
            h.in_reply_to,
            refs_json,
            h.subject,
            from_json,
            to_json,
            cc_json,
            bcc_json,
            reply_to_json,
            options.delivered_to,
            msg.snippet,
            sent_at,
            msg.received_at.as_millis(),
            unread,
            util::bool_int(msg.flags.flagged),
            util::bool_int(msg.flags.answered),
            util::bool_int(msg.flags.draft),
            size,
            has_att,
            body_state,
            tx.now,
            from_address,
            from_domain,
            options.topic.map(Topic::as_str)
        ])?;
        (id.into_inner(), tx.conn.last_insert_rowid(), true)
    };
    let unknown = set_memberships(tx, account.as_str(), &id, &msg.mailbox_keys)?;
    let refs_changed = found
        .as_ref()
        .is_none_or(|e| e.references_json != refs_json || e.in_reply_to != h.in_reply_to);
    if refs_changed {
        index_references(
            tx,
            account.as_str(),
            pk,
            h.in_reply_to.as_deref(),
            &h.references,
        )?;
    }
    let indexed_changed = found.as_ref().is_none_or(|e| {
        e.subject != h.subject
            || e.from_json != from_json
            || e.to_json != to_json
            || e.cc_json != cc_json
            || e.bcc_json != bcc_json
    });
    if indexed_changed {
        reindex(tx, pk, &id)?;
    }
    if created {
        let placement: String = tx
            .conn
            .prepare_cached("SELECT placement FROM messages WHERE pk = ?1")?
            .query_row([pk], |r| r.get(0))?;
        correspondents::record(
            tx.conn,
            account.as_str(),
            &correspondents::Occurrence {
                from: from.into_iter().collect(),
                to: &h.to,
                cc: &h.cc,
                bcc: &h.bcc,
                reply_to: &h.reply_to,
                at: msg.received_at.as_millis(),
                sent_placement: placement == "sent",
            },
        )?;
    }
    tx.mark_dirty(&conversation_id);
    Ok(UpsertResult {
        message_id: MessageId::new(id).map_err(|_| StorageError::Validation("stored id"))?,
        conversation_id: ConversationId::new(conversation_id)
            .map_err(|_| StorageError::Validation("stored id"))?,
        created,
        unknown_mailbox_keys: unknown,
    })
}

/// Conversation of a new message: provider thread key, else header threading.
fn assign(tx: &Tx<'_>, account: &AccountId, msg: &ProviderMessage) -> Result<ConversationId> {
    if let Some(t) = msg.thread_key.as_deref().filter(|t| !t.is_empty()) {
        return match tx.conversations().find_by_thread_key(account, t)? {
            Some(c) => Ok(c),
            None => conversations::create(tx, account, Some(t)),
        };
    }
    let h = &msg.headers;
    let mut ids: Vec<&str> = Vec::new();
    ids.extend(h.message_id.as_deref());
    ids.extend(h.in_reply_to.as_deref());
    ids.extend(h.references.iter().map(String::as_str));
    let found = tx.conversations().find_by_message_ids(account, &ids)?;
    match found.split_first() {
        None => conversations::create(tx, account, None),
        Some((first, rest)) => {
            if !rest.is_empty() {
                conversations::merge(tx, account, first, rest)?;
            }
            Ok(first.clone())
        }
    }
}

/// Replace the references index of one message.
fn index_references(
    tx: &Tx<'_>,
    account: &str,
    pk: i64,
    in_reply_to: Option<&str>,
    refs: &[String],
) -> Result<()> {
    tx.conn
        .prepare_cached("DELETE FROM message_refs WHERE message_pk = ?1")?
        .execute([pk])?;
    let mut ids: Vec<&str> = Vec::new();
    if refs.len() > MAX_INDEXED_REFERENCES {
        ids.extend(refs.first().map(String::as_str));
        ids.extend(
            refs[refs.len() - (MAX_INDEXED_REFERENCES - 1)..]
                .iter()
                .map(String::as_str),
        );
    } else {
        ids.extend(refs.iter().map(String::as_str));
    }
    ids.extend(in_reply_to);
    let mut insert = tx.conn.prepare_cached(
        "INSERT OR IGNORE INTO message_refs (account_id, rfc_id, message_pk) VALUES (?1, ?2, ?3)",
    )?;
    for id in ids.into_iter().filter(|s| !s.is_empty()) {
        insert.execute(params![account, id, pk])?;
    }
    Ok(())
}

/// Replace membership with exactly `keys`; recompute placement. Returns unknown keys.
fn set_memberships(
    tx: &Tx<'_>,
    account: &str,
    message_id: &str,
    keys: &[String],
) -> Result<Vec<String>> {
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    let mut unknown = Vec::new();
    let mut seen = BTreeSet::new();
    {
        let mut find = tx.conn.prepare_cached(
            "SELECT id FROM mailboxes WHERE account_id = ?1 AND provider_key = ?2",
        )?;
        for k in keys {
            if !seen.insert(k.as_str()) {
                continue;
            }
            match find
                .query_row([account, k.as_str()], |r| r.get::<_, String>(0))
                .optional()?
            {
                Some(id) => {
                    wanted.insert(id);
                }
                None => unknown.push(k.clone()),
            }
        }
    }
    let current: BTreeSet<String> = {
        let mut stmt = tx
            .conn
            .prepare_cached("SELECT mailbox_id FROM message_mailboxes WHERE message_id = ?1")?;
        let it = stmt.query_map([message_id], |r| r.get(0))?;
        it.collect::<rusqlite::Result<_>>()?
    };
    if current != wanted {
        let mut del = tx.conn.prepare_cached(
            "DELETE FROM message_mailboxes WHERE message_id = ?1 AND mailbox_id = ?2",
        )?;
        for mb in current.difference(&wanted) {
            del.execute([message_id, mb.as_str()])?;
        }
        let mut ins = tx.conn.prepare_cached(
            "INSERT INTO message_mailboxes (message_id, mailbox_id, account_id) VALUES (?1, ?2, ?3)",
        )?;
        for mb in wanted.difference(&current) {
            ins.execute([message_id, mb.as_str(), account])?;
        }
    }
    tx.conn
        .prepare_cached(PLACEMENT_SQL)?
        .execute([message_id])?;
    Ok(unknown)
}

/// (Re)write the FTS row of one message from its stored fields and body.
fn reindex(tx: &Tx<'_>, pk: i64, id: &str) -> Result<()> {
    let m: Option<(String, Option<String>, String, String, String)> = tx
        .conn
        .prepare_cached(
            "SELECT subject, from_json, to_json, cc_json, bcc_json FROM messages WHERE pk = ?1",
        )?
        .query_row([pk], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    let Some((subject, from_json, to_json, cc_json, bcc_json)) = m else {
        return Ok(());
    };
    let body: Option<String> = tx
        .conn
        .prepare_cached(
            "SELECT coalesce(search_text, text_body) FROM message_bodies WHERE message_id = ?1",
        )?
        .query_row([id], |r| r.get(0))
        .optional()?
        .flatten();
    let from: Option<EmailAddress> = util::from_json_or(from_json.as_deref(), None);
    let mut recipients = util::addresses(&to_json);
    recipients.extend(util::addresses(&cc_json));
    recipients.extend(util::addresses(&bcc_json));
    tx.conn
        .prepare_cached("DELETE FROM messages_fts WHERE rowid = ?1")?
        .execute([pk])?;
    tx.conn
        .prepare_cached(
            "INSERT INTO messages_fts (rowid, subject, sender, recipients, body) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![
            pk,
            subject,
            util::address_text(from.iter()),
            util::address_text(recipients.iter()),
            util::truncate_chars(body.as_deref().unwrap_or(""), MAX_INDEXED_BODY_CHARS)
        ])?;
    Ok(())
}

/// Rewrite the FTS row of the message with this `pk` (index rebuild).
pub(crate) fn reindex_pk(tx: &Tx<'_>, pk: i64) -> Result<()> {
    let id: Option<String> = tx
        .conn
        .prepare_cached("SELECT id FROM messages WHERE pk = ?1")?
        .query_row([pk], |r| r.get(0))
        .optional()?;
    match id {
        Some(id) => reindex(tx, pk, &id),
        None => Ok(()),
    }
}

/// Delete one message with its FTS entry, blobs and memberships; keep a tombstone.
fn remove_row(tx: &Tx<'_>, row: &Existing) -> Result<()> {
    let c = tx.conn;
    // Folder copies of this message: promote the oldest to primary.
    let promoted: Option<String> = c
        .prepare_cached("SELECT id FROM messages WHERE copy_of = ?1 ORDER BY pk LIMIT 1")?
        .query_row([row.id.as_str()], |r| r.get(0))
        .optional()?;
    if let Some(p) = promoted {
        c.prepare_cached("UPDATE messages SET copy_of = NULL WHERE id = ?1")?
            .execute([p.as_str()])?;
        c.prepare_cached("UPDATE messages SET copy_of = ?1 WHERE copy_of = ?2")?
            .execute([p.as_str(), row.id.as_str()])?;
    }
    c.prepare_cached("DELETE FROM messages_fts WHERE rowid = ?1")?
        .execute([row.pk])?;
    if let Some(rfc) = &row.rfc_message_id {
        c.prepare_cached(
            "INSERT OR REPLACE INTO message_tombstones (account_id, rfc_message_id, conversation_id, created_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![row.account_id, rfc, row.conversation_id, tx.now])?;
    }
    let mut released: Vec<String> = {
        let mut stmt = c.prepare_cached(
            "SELECT blob_id FROM attachments WHERE message_id = ?1 AND blob_id IS NOT NULL",
        )?;
        let it = stmt.query_map([row.id.as_str()], |r| r.get(0))?;
        it.collect::<rusqlite::Result<_>>()?
    };
    released.extend(row.raw_blob_id.clone());
    c.prepare_cached("DELETE FROM messages WHERE pk = ?1")?
        .execute([row.pk])?;
    for b in released {
        if let Ok(b) = BlobId::new(b) {
            blobs::forget(tx, &b)?;
        }
    }
    tx.mark_dirty(&row.conversation_id);
    Ok(())
}

/// Remove every message that is a member of `mailbox_id`. Returns the count.
pub(crate) fn remove_all_in_mailbox(tx: &Tx<'_>, mailbox_id: &str) -> Result<u64> {
    let rows: Vec<Existing> = {
        let mut stmt = tx.conn.prepare_cached(&format!(
            "{EXISTING_SELECT} WHERE id IN (SELECT message_id FROM message_mailboxes WHERE mailbox_id = ?1)"
        ))?;
        let it = stmt.query_map([mailbox_id], existing)?;
        it.collect::<rusqlite::Result<_>>()?
    };
    for r in &rows {
        remove_row(tx, r)?;
    }
    Ok(rows.len() as u64)
}

/* ------------------------------------------------- engine support (v3) */

/// A stored message of an account that carries a given RFC Message-ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfcMatch {
    pub id: MessageId,
    pub conversation_id: ConversationId,
    pub provider_key: String,
    /// Set when this row is a folder copy of another stored message.
    pub copy_of: Option<MessageId>,
    pub subject: String,
    /// Lower-cased address of the first From mailbox.
    pub from_address: Option<String>,
    pub sent_at: Option<offtray_contracts::Instant>,
}

/// Local state of one message: what an optimistic change touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMessageState {
    pub id: MessageId,
    pub account_id: AccountId,
    pub conversation_id: ConversationId,
    pub provider_key: String,
    pub unread: bool,
    pub starred: bool,
    pub is_draft: bool,
    /// Provider keys of the mailboxes holding it, sorted.
    pub mailbox_keys: Vec<String>,
    pub placement: super::Placement,
    pub received_at: offtray_contracts::Instant,
    pub copy_of: Option<MessageId>,
}

const LOCAL_STATE_SELECT: &str = "SELECT m.id, m.account_id, m.conversation_id, m.provider_key,
  m.unread, m.starred, m.is_draft, m.placement, m.received_at, m.copy_of,
  (SELECT json_group_array(k) FROM (SELECT mb.provider_key AS k FROM message_mailboxes mm
     JOIN mailboxes mb ON mb.id = mm.mailbox_id WHERE mm.message_id = m.id ORDER BY mb.provider_key))
FROM messages m";

fn local_state_row(r: &Row<'_>) -> rusqlite::Result<LocalMessageState> {
    let placement: String = r.get(7)?;
    Ok(LocalMessageState {
        id: id_col(r, 0)?,
        account_id: id_col(r, 1)?,
        conversation_id: id_col(r, 2)?,
        provider_key: r.get(3)?,
        unread: r.get::<_, i64>(4)? == 1,
        starred: r.get::<_, i64>(5)? == 1,
        is_draft: r.get::<_, i64>(6)? == 1,
        placement: util::enum_parse(&placement).unwrap_or(super::Placement::Archive),
        received_at: util::instant(r.get(8)?),
        copy_of: util::opt_id_col(r, 9)?,
        mailbox_keys: util::from_json_or(r.get::<_, Option<String>>(10)?.as_deref(), Vec::new()),
    })
}

impl Messages<'_> {
    /// Messages of `account` whose stored RFC Message-ID equals `rfc_id`
    /// (at most 50, oldest first). For folder-copy detection and threading
    /// collisions; a Message-ID is never an identity.
    pub fn by_rfc_message_id(&self, account: &AccountId, rfc_id: &str) -> Result<Vec<RfcMatch>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id, conversation_id, provider_key, copy_of, subject, from_json, sent_at
             FROM messages WHERE account_id = ?1 AND rfc_message_id = ?2 ORDER BY pk LIMIT 50",
        )?;
        let it = stmt.query_map([account.as_str(), rfc_id], |r| {
            let from: Option<EmailAddress> =
                util::from_json_or(r.get::<_, Option<String>>(5)?.as_deref(), None);
            Ok(RfcMatch {
                id: id_col(r, 0)?,
                conversation_id: id_col(r, 1)?,
                provider_key: r.get(2)?,
                copy_of: util::opt_id_col(r, 3)?,
                subject: r.get(4)?,
                from_address: from.map(|a| a.address.to_lowercase()),
                sent_at: util::opt_instant(r.get(6)?),
            })
        })?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// Local state of one message (scoped).
    pub fn local_state(
        &self,
        id: &MessageId,
        scope: Scope<'_>,
    ) -> Result<Option<LocalMessageState>> {
        let s = self
            .rx
            .conn
            .prepare_cached(&format!("{LOCAL_STATE_SELECT} WHERE m.id = ?1"))?
            .query_row([id.as_str()], local_state_row)
            .optional()?;
        Ok(s.filter(|s| in_scope(scope, s.account_id.as_str())))
    }

    /// Local state of every message of a conversation, oldest first.
    pub fn states_of_conversation(
        &self,
        conversation: &ConversationId,
        scope: Scope<'_>,
    ) -> Result<Vec<LocalMessageState>> {
        self.rx
            .conversations()
            .require_in_scope(conversation, scope)?;
        let mut stmt = self.rx.conn.prepare_cached(&format!(
            "{LOCAL_STATE_SELECT} WHERE m.conversation_id = ?1 ORDER BY m.received_at, m.pk"
        ))?;
        let it = stmt.query_map([conversation.as_str()], local_state_row)?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }

    /// Messages of `account` without a stored body, received at or after
    /// `since`, at most `max_size` bytes, newest first (background prefetch).
    pub fn pending_bodies(
        &self,
        account: &AccountId,
        since: offtray_contracts::Instant,
        max_size: u64,
        limit: u32,
    ) -> Result<Vec<(MessageId, String)>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id, provider_key FROM messages
             WHERE account_id = ?1 AND body_state = 'pending' AND received_at >= ?2
               AND size_bytes <= ?3
             ORDER BY received_at DESC, pk DESC LIMIT ?4",
        )?;
        let it = stmt.query_map(
            params![
                account.as_str(),
                since.as_millis(),
                util::sql_u64(max_size),
                i64::from(limit.clamp(1, 1000))
            ],
            |r| Ok((id_col(r, 0)?, r.get(1)?)),
        )?;
        Ok(it.collect::<rusqlite::Result<_>>()?)
    }
}

impl MessagesMut<'_> {
    /// Stamp a message as seen by the reconciliation pass `generation`.
    /// False when the key is unknown.
    pub fn mark_seen(&self, account: &AccountId, key: &str, generation: u64) -> Result<bool> {
        let n = self
            .tx
            .conn
            .prepare_cached(
                "UPDATE messages SET seen_gen = ?1 WHERE account_id = ?2 AND provider_key = ?3",
            )?
            .execute(params![util::sql_u64(generation), account.as_str(), key])?;
        Ok(n > 0)
    }

    /// End of a full reconciliation: remove up to `limit` messages of the
    /// account not seen by pass `generation` (received at or after `since`,
    /// when given). They leave tombstones; conversations holding app-local
    /// data (drafts, pins, priority, snoozes, pending mutations) are kept.
    /// Returns the number removed; call again while it equals `limit`.
    pub fn remove_unseen(
        &self,
        account: &AccountId,
        generation: u64,
        since: Option<offtray_contracts::Instant>,
        limit: u32,
    ) -> Result<u64> {
        let rows: Vec<Existing> = {
            let mut stmt = self.tx.conn.prepare_cached(&format!(
                "{EXISTING_SELECT} WHERE account_id = ?1 AND seen_gen < ?2
                   AND (?3 IS NULL OR received_at >= ?3) ORDER BY pk LIMIT ?4"
            ))?;
            let it = stmt.query_map(
                params![
                    account.as_str(),
                    util::sql_u64(generation),
                    since.map(offtray_contracts::Instant::as_millis),
                    i64::from(limit.max(1))
                ],
                existing,
            )?;
            it.collect::<rusqlite::Result<_>>()?
        };
        for r in &rows {
            remove_row(self.tx, r)?;
        }
        Ok(rows.len() as u64)
    }

    /// Mark a message as a folder copy of `primary` (same account and
    /// conversation), or clear it.
    pub fn set_copy_of(&self, id: &MessageId, primary: Option<&MessageId>) -> Result<()> {
        let row = by_id(self.tx, id.as_str(), None)?.ok_or(StorageError::NotFound("message"))?;
        if let Some(p) = primary {
            let target =
                by_id(self.tx, p.as_str(), None)?.ok_or(StorageError::NotFound("message"))?;
            if target.account_id != row.account_id || target.conversation_id != row.conversation_id
            {
                return Err(StorageError::Validation(
                    "a copy must be in the same account and conversation",
                ));
            }
            if target.id == row.id {
                return Err(StorageError::Validation("a message cannot copy itself"));
            }
        }
        self.tx.conn.execute(
            "UPDATE messages SET copy_of = ?1 WHERE pk = ?2",
            params![primary.map(MessageId::as_str), row.pk],
        )?;
        self.tx.mark_dirty(&row.conversation_id);
        Ok(())
    }
}

/* ------------------------------------------------------- render blocks */

/// Which stage of body work exceeded its budget (security review F-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderStage {
    Parse,
    Sanitize,
}

impl Messages<'_> {
    /// The sanitizer version for which this message was recorded as too
    /// expensive to display, if any.
    pub fn render_block(&self, id: &MessageId) -> Result<Option<(u32, RenderStage)>> {
        let row: Option<(i64, String)> = self
            .rx
            .conn
            .prepare_cached(
                "SELECT sanitizer_version, stage FROM render_blocks WHERE message_id = ?1",
            )?
            .query_row([id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row.map(|(v, s)| {
            let stage = if s == "parse" {
                RenderStage::Parse
            } else {
                RenderStage::Sanitize
            };
            (u32::try_from(v).unwrap_or(u32::MAX), stage)
        }))
    }
}

impl MessagesMut<'_> {
    /// Records that the body of `id` is too expensive to display with this
    /// sanitizer version (replaces an older record). False when the message
    /// is gone.
    pub fn set_render_block(
        &self,
        id: &MessageId,
        sanitizer_version: u32,
        stage: RenderStage,
    ) -> Result<bool> {
        let exists: i64 = self.tx.conn.query_row(
            "SELECT count(*) FROM messages WHERE id = ?1",
            [id.as_str()],
            |r| r.get(0),
        )?;
        if exists == 0 {
            return Ok(false);
        }
        self.tx.conn.execute(
            "INSERT INTO render_blocks (message_id, sanitizer_version, stage, recorded_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (message_id) DO UPDATE SET sanitizer_version = excluded.sanitizer_version,
               stage = excluded.stage, recorded_at = excluded.recorded_at",
            params![
                id.as_str(),
                i64::from(sanitizer_version),
                if stage == RenderStage::Parse {
                    "parse"
                } else {
                    "sanitize"
                },
                self.tx.now
            ],
        )?;
        Ok(true)
    }
}
