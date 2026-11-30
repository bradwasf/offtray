import {
  type AccountId,
  type AttachmentId,
  type ConversationId,
  type Draft,
  type DraftAttachment,
  DraftContent,
  type DraftId,
  type DraftKind,
  type IdentityId,
  type MessageId,
} from '@shm/contracts';
import type { Ctx } from '../context';
import { NotFoundError, StorageValidationError } from '../errors';
import { addresses, type BlobId, newId, parseJson, toIso } from '../util';
import type { BlobsRepo } from './blobs';
import type { Scope } from './conversations';

export interface NewDraft {
  accountId: AccountId;
  kind: DraftKind;
  identityId: IdentityId;
  content?: Partial<Omit<DraftContent, 'identityId'>>;
  /** Source message for replies/forwards. Must belong to `accountId`. */
  inReplyToMessageId?: MessageId | null;
  /** RFC Message-ID of the source and its References, kept even if the source row is later removed. */
  inReplyToRfcId?: string | null;
  references?: string[];
  conversationId?: ConversationId | null;
}

export type DraftUpdateResult =
  | { ok: true; draft: Draft }
  | { ok: false; reason: 'conflict'; current: Draft }
  | { ok: false; reason: 'not_found' };

export type DraftSyncState = Draft['syncState'];

interface Row {
  id: string;
  account_id: string;
  kind: DraftKind;
  identity_id: string;
  to_json: string;
  cc_json: string;
  bcc_json: string;
  subject: string;
  body_text: string;
  body_html: string | null;
  in_reply_to_message_id: string | null;
  in_reply_to_rfc_id: string | null;
  references_json: string;
  conversation_id: string | null;
  revision: number;
  provider_draft_key: string | null;
  sync_state: DraftSyncState;
  updated_at: number;
}

export interface DraftThreading {
  inReplyToRfcId: string | null;
  references: string[];
  providerDraftKey: string | null;
}

export class DraftsRepo {
  readonly #ctx: Ctx;
  readonly #blobs: BlobsRepo;

  constructor(ctx: Ctx, blobs: BlobsRepo) {
    this.#ctx = ctx;
    this.#blobs = blobs;
  }

  #row(id: DraftId, scope: Scope): Row | undefined {
    const r = this.#ctx.get<Row>('SELECT * FROM drafts WHERE id = ?', id);
    if (r && scope.accountId !== undefined && r.account_id !== scope.accountId) return undefined;
    return r;
  }

  #toDraft(r: Row): Draft {
    const atts = this.#ctx
      .all<{ id: string; filename: string; mime_type: string; size_bytes: number }>(
        `SELECT id, filename, mime_type, size_bytes FROM draft_attachments
         WHERE draft_id = ? ORDER BY created_at, id`,
        r.id,
      )
      .map((a): DraftAttachment => ({
        id: a.id as AttachmentId,
        filename: a.filename,
        mimeType: a.mime_type,
        sizeBytes: a.size_bytes,
      }));
    return {
      id: r.id as DraftId,
      accountId: r.account_id as AccountId,
      kind: r.kind,
      identityId: r.identity_id as IdentityId,
      to: addresses(r.to_json),
      cc: addresses(r.cc_json),
      bcc: addresses(r.bcc_json),
      subject: r.subject,
      bodyText: r.body_text,
      bodyHtml: r.body_html,
      inReplyToMessageId: r.in_reply_to_message_id as MessageId | null,
      conversationId: r.conversation_id as ConversationId | null,
      revision: r.revision,
      attachments: atts,
      updatedAt: toIso(r.updated_at),
      syncState: r.sync_state,
    };
  }

  #checkIdentity(accountId: string, identityId: string): void {
    if (
      !this.#ctx.get(
        'SELECT 1 FROM identities WHERE id = ? AND account_id = ?',
        identityId,
        accountId,
      )
    ) {
      throw new StorageValidationError('identity does not belong to the account');
    }
  }

  create(input: NewDraft): Draft {
    return this.#ctx.tx(() => {
      if (!this.#ctx.get('SELECT 1 FROM accounts WHERE id = ?', input.accountId)) {
        throw new NotFoundError('account');
      }
      this.#checkIdentity(input.accountId, input.identityId);
      let conversationId = input.conversationId ?? null;
      if (input.inReplyToMessageId) {
        const src = this.#ctx.get<{ account_id: string; conversation_id: string }>(
          'SELECT account_id, conversation_id FROM messages WHERE id = ?',
          input.inReplyToMessageId,
        );
        if (!src || src.account_id !== input.accountId) throw new NotFoundError('message');
        conversationId ??= src.conversation_id as ConversationId;
      }
      if (conversationId) {
        const c = this.#ctx.get<{ account_id: string }>(
          'SELECT account_id FROM conversations WHERE id = ?',
          conversationId,
        );
        if (!c || c.account_id !== input.accountId) throw new NotFoundError('conversation');
      }
      const content = DraftContent.parse({
        identityId: input.identityId,
        to: input.content?.to ?? [],
        cc: input.content?.cc ?? [],
        bcc: input.content?.bcc ?? [],
        subject: input.content?.subject ?? '',
        bodyText: input.content?.bodyText ?? '',
        bodyHtml: input.content?.bodyHtml ?? null,
      });
      const id = newId<DraftId>();
      const now = this.#ctx.now();
      this.#ctx.run(
        `INSERT INTO drafts (id, account_id, kind, identity_id, to_json, cc_json, bcc_json, subject,
           body_text, body_html, in_reply_to_message_id, in_reply_to_rfc_id, references_json,
           conversation_id, revision, sync_state, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 'local', ?, ?)`,
        id,
        input.accountId,
        input.kind,
        content.identityId,
        JSON.stringify(content.to),
        JSON.stringify(content.cc),
        JSON.stringify(content.bcc),
        content.subject,
        content.bodyText,
        content.bodyHtml,
        input.inReplyToMessageId ?? null,
        input.inReplyToRfcId ?? null,
        JSON.stringify(input.references ?? []),
        conversationId,
        now,
        now,
      );
      if (conversationId) this.#ctx.markDirty(conversationId);
      return this.#toDraft(this.#row(id, {}) as Row);
    });
  }

  get(id: DraftId, scope: Scope = {}): Draft | null {
    const r = this.#row(id, scope);
    return r ? this.#toDraft(r) : null;
  }

  list(accountId?: AccountId): Draft[] {
    const rows =
      accountId === undefined
        ? this.#ctx.all<Row>('SELECT * FROM drafts ORDER BY updated_at DESC, id DESC')
        : this.#ctx.all<Row>(
            'SELECT * FROM drafts WHERE account_id = ? ORDER BY updated_at DESC, id DESC',
            accountId,
          );
    return rows.map((r) => this.#toDraft(r));
  }

  /** Threading data and provider key, for building the RFC 5322 message. */
  threading(id: DraftId, scope: Scope = {}): DraftThreading | null {
    const r = this.#row(id, scope);
    if (!r) return null;
    return {
      inReplyToRfcId: r.in_reply_to_rfc_id,
      references: parseJson<string[]>(r.references_json, []),
      providerDraftKey: r.provider_draft_key,
    };
  }

  /**
   * Optimistic concurrency: applies only if the stored revision equals
   * `expectedRevision`, then increments it. A mismatch returns the current
   * draft as a typed conflict and changes nothing.
   */
  update(
    id: DraftId,
    expectedRevision: number,
    content: DraftContent,
    scope: Scope = {},
  ): DraftUpdateResult {
    const parsed = DraftContent.parse(content);
    return this.#ctx.tx(() => {
      const cur = this.#row(id, scope);
      if (!cur) return { ok: false, reason: 'not_found' };
      if (cur.revision !== expectedRevision) {
        return { ok: false, reason: 'conflict', current: this.#toDraft(cur) };
      }
      this.#checkIdentity(cur.account_id, parsed.identityId);
      const r = this.#ctx.run(
        `UPDATE drafts SET identity_id = ?, to_json = ?, cc_json = ?, bcc_json = ?, subject = ?,
           body_text = ?, body_html = ?, revision = revision + 1,
           sync_state = CASE WHEN sync_state = 'synced' THEN 'local' ELSE sync_state END,
           updated_at = ?
         WHERE id = ? AND revision = ?`,
        parsed.identityId,
        JSON.stringify(parsed.to),
        JSON.stringify(parsed.cc),
        JSON.stringify(parsed.bcc),
        parsed.subject,
        parsed.bodyText,
        parsed.bodyHtml,
        this.#ctx.now(),
        id,
        expectedRevision,
      );
      if (r.changes !== 1) {
        return { ok: false, reason: 'conflict', current: this.#toDraft(this.#row(id, {}) as Row) };
      }
      if (cur.conversation_id) this.#ctx.markDirty(cur.conversation_id);
      return { ok: true, draft: this.#toDraft(this.#row(id, {}) as Row) };
    });
  }

  /** Server-side sync bookkeeping. Does not change the revision. */
  setSyncState(id: DraftId, state: DraftSyncState, providerDraftKey?: string | null): void {
    this.#ctx.tx(() => {
      const cur = this.#row(id, {});
      if (!cur) throw new NotFoundError('draft');
      this.#ctx.run(
        `UPDATE drafts SET sync_state = ?,
           provider_draft_key = CASE WHEN ? THEN ? ELSE provider_draft_key END WHERE id = ?`,
        state,
        providerDraftKey === undefined ? 0 : 1,
        providerDraftKey ?? null,
        id,
      );
      if (cur.conversation_id) this.#ctx.markDirty(cur.conversation_id);
    });
  }

  /** Deletes the draft and its attachment blobs. */
  delete(id: DraftId, scope: Scope = {}): boolean {
    return this.#ctx.tx(() => {
      const cur = this.#row(id, scope);
      if (!cur) return false;
      const blobs = this.#ctx
        .all<{ blob_id: string }>('SELECT blob_id FROM draft_attachments WHERE draft_id = ?', id)
        .map((r) => r.blob_id);
      this.#ctx.run('DELETE FROM drafts WHERE id = ?', id);
      this.#blobs.deleteMany(blobs);
      if (cur.conversation_id) this.#ctx.markDirty(cur.conversation_id);
      return true;
    });
  }

  /**
   * Store an attachment (encrypted, chunked blob) and link it. Attachments are
   * separate resources: adding/removing one does not bump the draft revision.
   */
  addAttachment(
    id: DraftId,
    file: { filename: string; mimeType: string; data: Uint8Array },
    scope: Scope = {},
  ): DraftAttachment {
    return this.#ctx.tx(() => {
      const cur = this.#row(id, scope);
      if (!cur) throw new NotFoundError('draft');
      const blobId = this.#blobs.put(file.data, {
        accountId: cur.account_id as AccountId,
        kind: 'draft_attachment',
      });
      const attId = newId<AttachmentId>();
      this.#ctx.run(
        `INSERT INTO draft_attachments (id, draft_id, filename, mime_type, size_bytes, blob_id, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)`,
        attId,
        id,
        file.filename,
        file.mimeType,
        file.data.byteLength,
        blobId,
        this.#ctx.now(),
      );
      return {
        id: attId,
        filename: file.filename,
        mimeType: file.mimeType,
        sizeBytes: file.data.byteLength,
      };
    });
  }

  removeAttachment(id: DraftId, attachmentId: AttachmentId, scope: Scope = {}): boolean {
    return this.#ctx.tx(() => {
      if (!this.#row(id, scope)) throw new NotFoundError('draft');
      const a = this.#ctx.get<{ blob_id: string }>(
        'SELECT blob_id FROM draft_attachments WHERE id = ? AND draft_id = ?',
        attachmentId,
        id,
      );
      if (!a) return false;
      this.#ctx.run('DELETE FROM draft_attachments WHERE id = ?', attachmentId);
      this.#blobs.delete(a.blob_id as BlobId);
      return true;
    });
  }

  /** Attachment metadata plus its blob id (for building the outgoing message). */
  attachmentBlobs(id: DraftId, scope: Scope = {}): Array<DraftAttachment & { blobId: BlobId }> {
    if (!this.#row(id, scope)) throw new NotFoundError('draft');
    return this.#ctx
      .all<{
        id: string;
        filename: string;
        mime_type: string;
        size_bytes: number;
        blob_id: string;
      }>(
        `SELECT id, filename, mime_type, size_bytes, blob_id FROM draft_attachments
         WHERE draft_id = ? ORDER BY created_at, id`,
        id,
      )
      .map((a) => ({
        id: a.id as AttachmentId,
        filename: a.filename,
        mimeType: a.mime_type,
        sizeBytes: a.size_bytes,
        blobId: a.blob_id as BlobId,
      }));
  }
}
