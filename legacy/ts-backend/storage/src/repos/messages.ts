import type {
  AccountId,
  AttachmentId,
  AttachmentMeta,
  BodyState,
  ConversationId,
  EmailAddress,
  MailboxId,
  MessageId,
  MessageSummary,
  ProviderMessage,
  ProviderMessageFlags,
} from '@shm/contracts';
import type { Ctx } from '../context';
import { NotFoundError, StorageValidationError } from '../errors';
import { PLACEMENT_SQL } from '../placement';
import { buildMessageSummaries, MESSAGE_SELECT, type MessageRow, toAttachmentMeta } from '../read';
import { addresses, addressText, type BlobId, newId, parseJson, toInt } from '../util';
import type { BlobsRepo } from './blobs';
import type { ConversationsRepo, Scope } from './conversations';

/** Provider metadata of one message plus fields the engine derives itself. */
export type MessageInput = ProviderMessage & {
  /** Receiving alias when established reliably. */
  deliveredTo?: string | null;
  bodyState?: BodyState;
};

export interface UpsertResult {
  messageId: MessageId;
  conversationId: ConversationId;
  created: boolean;
  /** Mailbox keys that matched no known mailbox of the account (ignored). */
  unknownMailboxKeys: string[];
}

export interface BodyInput {
  text: string | null;
  /** ORIGINAL, unsanitized HTML. Sanitization happens at read time in mail-core. */
  html: string | null;
  /** Raw header block as text. */
  rawHeaders: string | null;
  /** Text to index when it differs from `text` (e.g. text derived from an HTML-only body). */
  searchText?: string | null;
  truncated?: boolean;
  /** Defaults to `ready`. */
  bodyState?: BodyState;
}

export interface StoredBody {
  messageId: MessageId;
  text: string | null;
  /** UNSANITIZED original HTML. Never render it: sanitize first, then only in the sandboxed reader frame. */
  unsafeHtml: string | null;
  rawHeaders: string | null;
  truncated: boolean;
}

export interface AttachmentInput {
  /** Sanitized display filename. */
  filename: string;
  mimeType: string;
  sizeBytes: number;
  inline: boolean;
  contentId: string | null;
  /** MIME part path or provider attachment id, used to fetch the content. */
  partRef: string;
  preview?: AttachmentMeta['preview'];
  /** Cached content, if stored. */
  blobId?: BlobId | null;
}

export interface StoredAttachment extends AttachmentMeta {
  accountId: AccountId;
  contentId: string | null;
  partRef: string;
  blobId: BlobId | null;
}

interface ExistingRow {
  pk: number;
  id: string;
  account_id: string;
  conversation_id: string;
  subject: string;
  from_json: string | null;
  to_json: string;
  cc_json: string;
  bcc_json: string;
  rfc_message_id: string | null;
  raw_blob_id: string | null;
}

const EXISTING_SELECT = `SELECT pk, id, account_id, conversation_id, subject, from_json, to_json,
  cc_json, bcc_json, rfc_message_id, raw_blob_id FROM messages`;

/** FTS body text cap per message. */
const MAX_INDEXED_BODY_CHARS = 200_000;

export class MessagesRepo {
  readonly #ctx: Ctx;
  readonly #conversations: ConversationsRepo;
  readonly #blobs: BlobsRepo;

  constructor(ctx: Ctx, conversations: ConversationsRepo, blobs: BlobsRepo) {
    this.#ctx = ctx;
    this.#conversations = conversations;
    this.#blobs = blobs;
  }

  /* --------------------------------------------------------------- lookups */

  #byKey(accountId: AccountId, key: string): ExistingRow | undefined {
    return this.#ctx.get<ExistingRow>(
      `${EXISTING_SELECT} WHERE account_id = ? AND provider_key = ?`,
      accountId,
      key,
    );
  }

  #byId(id: MessageId, scope: Scope = {}): ExistingRow | undefined {
    const row = this.#ctx.get<ExistingRow>(`${EXISTING_SELECT} WHERE id = ?`, id);
    if (row && scope.accountId !== undefined && row.account_id !== scope.accountId)
      return undefined;
    return row;
  }

  idByKey(accountId: AccountId, key: string): MessageId | null {
    return (this.#byKey(accountId, key)?.id as MessageId | undefined) ?? null;
  }

  /** Provider key of a message (for building provider mutations). */
  keyOf(id: MessageId, scope: Scope = {}): { accountId: AccountId; key: string } | null {
    const row = this.#ctx.get<{ account_id: string; provider_key: string }>(
      'SELECT account_id, provider_key FROM messages WHERE id = ?',
      id,
    );
    if (!row || (scope.accountId !== undefined && row.account_id !== scope.accountId)) return null;
    return { accountId: row.account_id as AccountId, key: row.provider_key };
  }

  /** Provider keys of every message of a conversation. */
  keysOfConversation(conversationId: ConversationId, scope: Scope = {}): string[] {
    this.#conversations.requireInScope(conversationId, scope);
    return this.#ctx
      .all<{ k: string }>(
        'SELECT provider_key AS k FROM messages WHERE conversation_id = ? ORDER BY received_at, pk',
        conversationId,
      )
      .map((r) => r.k);
  }

  get(id: MessageId, scope: Scope = {}): MessageSummary | null {
    const row = this.#ctx.get<MessageRow>(`${MESSAGE_SELECT} WHERE m.id = ?`, id);
    if (!row || (scope.accountId !== undefined && row.account_id !== scope.accountId)) return null;
    return buildMessageSummaries(this.#ctx, [row])[0] ?? null;
  }

  /* ---------------------------------------------------------------- writes */

  /**
   * Create or replace a message by its provider key (flags, mailbox
   * membership, headers). New messages are assigned to `options.conversationId`
   * when given, otherwise by provider thread key, otherwise by RFC Message-ID /
   * In-Reply-To / References (merging conversations the message bridges),
   * otherwise to a new conversation. Placement and conversation aggregates are
   * recomputed in the same transaction.
   */
  upsert(
    accountId: AccountId,
    msg: MessageInput,
    options: { conversationId?: ConversationId } = {},
  ): UpsertResult {
    if (typeof msg.key !== 'string' || msg.key.length === 0) {
      throw new StorageValidationError('message key is required');
    }
    return this.#ctx.tx(() => {
      if (options.conversationId !== undefined) {
        this.#conversations.requireInScope(options.conversationId, { accountId });
      }
      const existing = this.#byKey(accountId, msg.key);
      const conversationId =
        options.conversationId ??
        (existing?.conversation_id as ConversationId | undefined) ??
        this.#assign(accountId, msg);
      const now = this.#ctx.now();
      const h = msg.headers;
      const from = h.from[0] ?? null;
      const fields = {
        conv: conversationId,
        threadKey: msg.threadKey,
        rfcId: h.messageId,
        inReplyTo: h.inReplyTo,
        refs: JSON.stringify(h.references ?? []),
        subject: h.subject ?? '',
        from: from ? JSON.stringify(from) : null,
        to: JSON.stringify(h.to ?? []),
        cc: JSON.stringify(h.cc ?? []),
        bcc: JSON.stringify(h.bcc ?? []),
        replyTo: JSON.stringify(h.replyTo ?? []),
        deliveredTo: msg.deliveredTo ?? null,
        snippet: msg.snippet,
        sentAt: h.date,
        receivedAt: msg.receivedAt,
        unread: toInt(!msg.flags.seen),
        starred: toInt(msg.flags.flagged),
        answered: toInt(msg.flags.answered),
        isDraft: toInt(msg.flags.draft),
        size: Math.max(0, Math.trunc(msg.sizeBytes)),
        hasAtt: msg.hasAttachments === null ? null : toInt(msg.hasAttachments),
        bodyState: msg.bodyState ?? null,
        now,
      };
      let id: MessageId;
      let pk: number;
      if (existing) {
        id = existing.id as MessageId;
        pk = existing.pk;
        this.#ctx.run(
          `UPDATE messages SET conversation_id = :conv, provider_thread_key = :threadKey,
             rfc_message_id = :rfcId, in_reply_to = :inReplyTo, references_json = :refs,
             subject = :subject, from_json = :from, to_json = :to, cc_json = :cc, bcc_json = :bcc,
             reply_to_json = :replyTo, delivered_to = coalesce(:deliveredTo, delivered_to),
             snippet = coalesce(:snippet, snippet), sent_at = :sentAt, received_at = :receivedAt,
             unread = :unread, starred = :starred, answered = :answered, is_draft = :isDraft,
             size_bytes = :size, has_attachments = coalesce(:hasAtt, has_attachments),
             body_state = coalesce(:bodyState, body_state), updated_at = :now
           WHERE pk = :pk`,
          { ...fields, pk },
        );
        if (existing.conversation_id !== conversationId) {
          this.#ctx.markDirty(existing.conversation_id);
        }
      } else {
        id = newId<MessageId>();
        const r = this.#ctx.run(
          `INSERT INTO messages (id, account_id, conversation_id, provider_key, provider_thread_key,
             rfc_message_id, in_reply_to, references_json, subject, from_json, to_json, cc_json,
             bcc_json, reply_to_json, delivered_to, snippet, sent_at, received_at, unread, starred,
             answered, is_draft, size_bytes, has_attachments, body_state, created_at, updated_at)
           VALUES (:id, :acct, :conv, :key, :threadKey, :rfcId, :inReplyTo, :refs, :subject, :from,
             :to, :cc, :bcc, :replyTo, :deliveredTo, coalesce(:snippet, ''), :sentAt, :receivedAt,
             :unread, :starred, :answered, :isDraft, :size, coalesce(:hasAtt, 0),
             coalesce(:bodyState, 'pending'), :now, :now)`,
          { ...fields, id, acct: accountId, key: msg.key },
        );
        pk = Number(r.lastInsertRowid);
      }
      const unknown = this.#setMemberships(accountId, id, msg.mailboxKeys ?? []);
      const indexedChanged =
        !existing ||
        existing.subject !== fields.subject ||
        existing.from_json !== fields.from ||
        existing.to_json !== fields.to ||
        existing.cc_json !== fields.cc ||
        existing.bcc_json !== fields.bcc;
      if (indexedChanged) this.#reindex(pk, id);
      this.#ctx.markDirty(conversationId);
      return { messageId: id, conversationId, created: !existing, unknownMailboxKeys: unknown };
    });
  }

  #assign(accountId: AccountId, msg: MessageInput): ConversationId {
    if (msg.threadKey) {
      return (
        this.#conversations.findByThreadKey(accountId, msg.threadKey) ??
        this.#conversations.create(accountId, { threadKey: msg.threadKey })
      );
    }
    const h = msg.headers;
    const ids = [h.messageId, h.inReplyTo, ...(h.references ?? [])].filter(
      (x): x is string => typeof x === 'string' && x.length > 0,
    );
    const found = this.#conversations.findByMessageIds(accountId, ids);
    const first = found[0];
    if (!first) return this.#conversations.create(accountId);
    if (found.length > 1) this.#conversations.merge(accountId, first, found.slice(1));
    return first;
  }

  /** Replace membership with exactly `mailboxKeys`; returns unknown keys. */
  #setMemberships(
    accountId: AccountId,
    messageId: MessageId,
    mailboxKeys: readonly string[],
  ): string[] {
    const resolved = this.#resolveMailboxes(accountId, mailboxKeys);
    const current = new Set(
      this.#ctx
        .all<{ mailbox_id: string }>(
          'SELECT mailbox_id FROM message_mailboxes WHERE message_id = ?',
          messageId,
        )
        .map((r) => r.mailbox_id),
    );
    const wanted = new Set(resolved.ids);
    for (const mb of current) {
      if (!wanted.has(mb)) {
        this.#ctx.run(
          'DELETE FROM message_mailboxes WHERE message_id = ? AND mailbox_id = ?',
          messageId,
          mb,
        );
      }
    }
    for (const mb of wanted) {
      if (!current.has(mb)) {
        this.#ctx.run(
          'INSERT INTO message_mailboxes (message_id, mailbox_id, account_id) VALUES (?, ?, ?)',
          messageId,
          mb,
          accountId,
        );
      }
    }
    this.#ctx.run(PLACEMENT_SQL, messageId);
    return resolved.unknown;
  }

  #resolveMailboxes(
    accountId: AccountId,
    keys: readonly string[],
  ): { ids: string[]; unknown: string[] } {
    if (keys.length === 0) return { ids: [], unknown: [] };
    const rows = this.#ctx.all<{ id: string; provider_key: string }>(
      `SELECT id, provider_key FROM mailboxes
       WHERE account_id = ? AND provider_key IN (SELECT value FROM json_each(?))`,
      accountId,
      JSON.stringify([...new Set(keys)]),
    );
    const known = new Map(rows.map((r) => [r.provider_key, r.id]));
    return {
      ids: [...known.values()],
      unknown: [...new Set(keys)].filter((k) => !known.has(k)),
    };
  }

  /** Flags changed at the provider; membership untouched. Returns false if the key is unknown. */
  setFlags(accountId: AccountId, key: string, flags: ProviderMessageFlags): boolean {
    return this.#ctx.tx(() => {
      const row = this.#byKey(accountId, key);
      if (!row) return false;
      this.#ctx.run(
        `UPDATE messages SET unread = ?, starred = ?, answered = ?, is_draft = ?, updated_at = ?
         WHERE pk = ?`,
        toInt(!flags.seen),
        toInt(flags.flagged),
        toInt(flags.answered),
        toInt(flags.draft),
        this.#ctx.now(),
        row.pk,
      );
      this.#ctx.markDirty(row.conversation_id);
      return true;
    });
  }

  /** Optimistic local flag change by message id (before the provider confirms). */
  setLocalFlags(
    id: MessageId,
    patch: { unread?: boolean; starred?: boolean },
    scope: Scope = {},
  ): void {
    this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      this.#ctx.run(
        `UPDATE messages SET unread = coalesce(?, unread), starred = coalesce(?, starred),
           updated_at = ? WHERE pk = ?`,
        patch.unread === undefined ? null : toInt(patch.unread),
        patch.starred === undefined ? null : toInt(patch.starred),
        this.#ctx.now(),
        row.pk,
      );
      this.#ctx.markDirty(row.conversation_id);
    });
  }

  /** Label membership delta (labels providers). Returns false if the key is unknown. */
  applyMailboxDelta(
    accountId: AccountId,
    key: string,
    add: readonly string[],
    remove: readonly string[],
  ): boolean {
    return this.#ctx.tx(() => {
      const row = this.#byKey(accountId, key);
      if (!row) return false;
      const current = this.#ctx
        .all<{ provider_key: string }>(
          `SELECT mb.provider_key FROM message_mailboxes mm JOIN mailboxes mb ON mb.id = mm.mailbox_id
           WHERE mm.message_id = ?`,
          row.id,
        )
        .map((r) => r.provider_key);
      const next = new Set(current);
      for (const k of remove) next.delete(k);
      for (const k of add) next.add(k);
      this.#setMemberships(accountId, row.id as MessageId, [...next]);
      this.#ctx.markDirty(row.conversation_id);
      return true;
    });
  }

  /** The message (or this folder copy) no longer exists at the provider. */
  remove(accountId: AccountId, key: string): boolean {
    return this.#ctx.tx(() => {
      const row = this.#byKey(accountId, key);
      if (!row) return false;
      this.removeRow(row);
      return true;
    });
  }

  /** @internal Delete one message row with its FTS entry, blobs and memberships; keep a tombstone. */
  removeRow(row: ExistingRow): void {
    const ctx = this.#ctx;
    ctx.run('DELETE FROM messages_fts WHERE rowid = ?', row.pk);
    if (row.rfc_message_id) {
      ctx.run(
        `INSERT OR REPLACE INTO message_tombstones (account_id, rfc_message_id, conversation_id, created_at)
         VALUES (?, ?, ?, ?)`,
        row.account_id,
        row.rfc_message_id,
        row.conversation_id,
        ctx.now(),
      );
    }
    const blobIds = ctx
      .all<{ blob_id: string }>(
        'SELECT blob_id FROM attachments WHERE message_id = ? AND blob_id IS NOT NULL',
        row.id,
      )
      .map((r) => r.blob_id);
    ctx.run('DELETE FROM messages WHERE pk = ?', row.pk);
    this.#blobs.deleteMany([row.raw_blob_id, ...blobIds]);
    ctx.markDirty(row.conversation_id);
  }

  /** @internal Remove every message that is a member of `mailboxId`. */
  removeAllInMailbox(mailboxId: string): number {
    const rows = this.#ctx.all<ExistingRow>(
      `${EXISTING_SELECT} WHERE id IN (SELECT message_id FROM message_mailboxes WHERE mailbox_id = ?)`,
      mailboxId,
    );
    for (const r of rows) this.removeRow(r);
    return rows.length;
  }

  /**
   * A provider move changed the message's key (IMAP MOVE/COPY). The row, its
   * id, body, attachments and every app-local link (drafts replying to it,
   * pending mutations, conversation) are kept. If a row with `newKey` was
   * already synced, that duplicate is removed first. Optionally replaces the
   * mailbox membership in the same transaction.
   */
  rekey(
    accountId: AccountId,
    oldKey: string,
    newKey: string,
    options: { mailboxKeys?: readonly string[] } = {},
  ): MessageId | null {
    if (!newKey) throw new StorageValidationError('new key is required');
    return this.#ctx.tx(() => {
      const row = this.#byKey(accountId, oldKey);
      if (!row) return null;
      if (newKey !== oldKey) {
        const dup = this.#byKey(accountId, newKey);
        if (dup) this.removeRow(dup);
        this.#ctx.run(
          'UPDATE messages SET provider_key = ?, updated_at = ? WHERE pk = ?',
          newKey,
          this.#ctx.now(),
          row.pk,
        );
      }
      if (options.mailboxKeys)
        this.#setMemberships(accountId, row.id as MessageId, options.mailboxKeys);
      this.#ctx.markDirty(row.conversation_id);
      return row.id as MessageId;
    });
  }

  /** Move a message to another conversation of the same account (threading correction). */
  moveToConversation(id: MessageId, conversationId: ConversationId, scope: Scope = {}): void {
    this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      this.#conversations.requireInScope(conversationId, {
        accountId: row.account_id as AccountId,
      });
      this.#ctx.run('UPDATE messages SET conversation_id = ? WHERE pk = ?', conversationId, row.pk);
      this.#ctx.markDirty(row.conversation_id);
      this.#ctx.markDirty(conversationId);
    });
  }

  /** Update fields derived from the parsed body. */
  updateDerived(
    id: MessageId,
    patch: {
      snippet?: string;
      hasAttachments?: boolean;
      bodyState?: BodyState;
      deliveredTo?: string | null;
    },
    scope: Scope = {},
  ): void {
    this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      this.#ctx.run(
        `UPDATE messages SET snippet = coalesce(:snippet, snippet),
           has_attachments = coalesce(:hasAtt, has_attachments),
           body_state = coalesce(:bodyState, body_state),
           delivered_to = CASE WHEN :setDelivered = 1 THEN :deliveredTo ELSE delivered_to END,
           updated_at = :now WHERE pk = :pk`,
        {
          pk: row.pk,
          snippet: patch.snippet ?? null,
          hasAtt: patch.hasAttachments === undefined ? null : toInt(patch.hasAttachments),
          bodyState: patch.bodyState ?? null,
          setDelivered: toInt(patch.deliveredTo !== undefined),
          deliveredTo: patch.deliveredTo ?? null,
          now: this.#ctx.now(),
        },
      );
      this.#ctx.markDirty(row.conversation_id);
    });
  }

  /** Attach the raw RFC 5322 source (a blob). Replaces and deletes any previous one. */
  setRawBlob(id: MessageId, blobId: BlobId | null, scope: Scope = {}): void {
    this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      this.#ctx.run('UPDATE messages SET raw_blob_id = ? WHERE pk = ?', blobId, row.pk);
      if (row.raw_blob_id && row.raw_blob_id !== blobId)
        this.#blobs.delete(row.raw_blob_id as BlobId);
    });
  }

  rawBlobId(id: MessageId, scope: Scope = {}): BlobId | null {
    return (this.#byId(id, scope)?.raw_blob_id as BlobId | null | undefined) ?? null;
  }

  /* ------------------------------------------------------------ bodies/FTS */

  /** Store the body and update the full-text index in the same transaction. */
  putBody(id: MessageId, body: BodyInput, scope: Scope = {}): void {
    this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      const search =
        body.searchText !== undefined && body.searchText !== body.text ? body.searchText : null;
      this.#ctx.run(
        `INSERT INTO message_bodies (message_id, text_body, html_body, raw_headers, search_text, truncated, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (message_id) DO UPDATE SET text_body = excluded.text_body,
           html_body = excluded.html_body, raw_headers = excluded.raw_headers,
           search_text = excluded.search_text, truncated = excluded.truncated,
           updated_at = excluded.updated_at`,
        id,
        body.text,
        body.html,
        body.rawHeaders,
        search,
        toInt(body.truncated ?? false),
        this.#ctx.now(),
      );
      this.#ctx.run(
        'UPDATE messages SET body_state = ?, body_indexed = 1 WHERE pk = ?',
        body.bodyState ?? 'ready',
        row.pk,
      );
      this.#reindex(row.pk, id);
      this.#ctx.markDirty(row.conversation_id);
    });
  }

  getBody(id: MessageId, scope: Scope = {}): StoredBody | null {
    if (!this.#byId(id, scope)) return null;
    const b = this.#ctx.get<{
      text_body: string | null;
      html_body: string | null;
      raw_headers: string | null;
      truncated: number;
    }>(
      'SELECT text_body, html_body, raw_headers, truncated FROM message_bodies WHERE message_id = ?',
      id,
    );
    if (!b) return null;
    return {
      messageId: id,
      text: b.text_body,
      unsafeHtml: b.html_body,
      rawHeaders: b.raw_headers,
      truncated: b.truncated === 1,
    };
  }

  /** Remove the stored body (e.g. cache eviction); the message stays searchable by its headers. */
  deleteBody(id: MessageId, scope: Scope = {}): void {
    this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      this.#ctx.run('DELETE FROM message_bodies WHERE message_id = ?', id);
      this.#ctx.run(
        `UPDATE messages SET body_state = 'pending', body_indexed = 0 WHERE pk = ?`,
        row.pk,
      );
      this.#reindex(row.pk, id);
    });
  }

  /** @internal (Re)write the FTS row of one message from its stored fields and body. */
  reindexByPk(pk: number): void {
    const id = this.#ctx.get<{ id: string }>('SELECT id FROM messages WHERE pk = ?', pk)?.id;
    if (id) this.#reindex(pk, id);
  }

  #reindex(pk: number, id: string): void {
    const m = this.#ctx.get<{
      subject: string;
      from_json: string | null;
      to_json: string;
      cc_json: string;
      bcc_json: string;
    }>('SELECT subject, from_json, to_json, cc_json, bcc_json FROM messages WHERE pk = ?', pk);
    if (!m) return;
    const b = this.#ctx.get<{ t: string | null }>(
      'SELECT coalesce(search_text, text_body) AS t FROM message_bodies WHERE message_id = ?',
      id,
    );
    const from = parseJson<EmailAddress | null>(m.from_json, null);
    this.#ctx.run('DELETE FROM messages_fts WHERE rowid = ?', pk);
    this.#ctx.run(
      'INSERT INTO messages_fts (rowid, subject, sender, recipients, body) VALUES (?, ?, ?, ?, ?)',
      pk,
      m.subject,
      from ? addressText([from]) : '',
      addressText([...addresses(m.to_json), ...addresses(m.cc_json), ...addresses(m.bcc_json)]),
      (b?.t ?? '').slice(0, MAX_INDEXED_BODY_CHARS),
    );
  }

  /* ----------------------------------------------------------- attachments */

  /** Replace the attachment metadata of a message (after parsing its MIME structure). */
  setAttachments(
    id: MessageId,
    list: readonly AttachmentInput[],
    scope: Scope = {},
  ): AttachmentMeta[] {
    return this.#ctx.tx(() => {
      const row = this.#byId(id, scope);
      if (!row) throw new NotFoundError('message');
      const old = this.#ctx
        .all<{ blob_id: string | null }>('SELECT blob_id FROM attachments WHERE message_id = ?', id)
        .map((r) => r.blob_id);
      this.#ctx.run('DELETE FROM attachments WHERE message_id = ?', id);
      const keep = new Set(list.map((a) => a.blobId ?? null));
      this.#blobs.deleteMany(old.filter((b) => b !== null && !keep.has(b as BlobId)));
      list.forEach((a, i) => {
        this.#ctx.run(
          `INSERT INTO attachments (id, message_id, ordinal, filename, mime_type, size_bytes, inline,
             content_id, part_ref, preview, blob_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
          newId<AttachmentId>(),
          id,
          i,
          a.filename,
          a.mimeType,
          Math.max(0, Math.trunc(a.sizeBytes)),
          toInt(a.inline),
          a.contentId,
          a.partRef,
          a.preview ?? 'none',
          a.blobId ?? null,
        );
      });
      this.#ctx.run(
        'UPDATE messages SET has_attachments = ? WHERE pk = ?',
        toInt(list.some((a) => !a.inline)),
        row.pk,
      );
      this.#ctx.markDirty(row.conversation_id);
      return this.#ctx
        .all<Parameters<typeof toAttachmentMeta>[0]>(
          `SELECT id, message_id, filename, mime_type, size_bytes, inline, preview
           FROM attachments WHERE message_id = ? ORDER BY ordinal`,
          id,
        )
        .map(toAttachmentMeta);
    });
  }

  /** Attachment addressed by message- and attachment-id (both must match, and the scope). */
  getAttachment(
    messageId: MessageId,
    attachmentId: AttachmentId,
    scope: Scope = {},
  ): StoredAttachment | null {
    const row = this.#ctx.get<
      Parameters<typeof toAttachmentMeta>[0] & {
        account_id: string;
        content_id: string | null;
        part_ref: string;
        blob_id: string | null;
      }
    >(
      `SELECT a.id, a.message_id, a.filename, a.mime_type, a.size_bytes, a.inline, a.preview,
              a.content_id, a.part_ref, a.blob_id, m.account_id
       FROM attachments a JOIN messages m ON m.id = a.message_id
       WHERE a.id = ? AND a.message_id = ?`,
      attachmentId,
      messageId,
    );
    if (!row || (scope.accountId !== undefined && row.account_id !== scope.accountId)) return null;
    return {
      ...toAttachmentMeta(row),
      accountId: row.account_id as AccountId,
      contentId: row.content_id,
      partRef: row.part_ref,
      blobId: row.blob_id as BlobId | null,
    };
  }

  /** Mailbox ids of a message. */
  mailboxIds(id: MessageId): MailboxId[] {
    return this.#ctx
      .all<{ mailbox_id: string }>(
        'SELECT mailbox_id FROM message_mailboxes WHERE message_id = ? ORDER BY mailbox_id',
        id,
      )
      .map((r) => r.mailbox_id as MailboxId);
  }
}
