import { z } from 'zod';

/**
 * Application identifiers are opaque, URL-safe strings minted by the server
 * (ULIDs in practice). They are never provider identifiers: provider keys are
 * always scoped to an account and are not exposed as primary keys.
 */
const opaqueId = <B extends string>(_brand: B) =>
  z
    .string()
    .min(1)
    .max(64)
    .regex(/^[A-Za-z0-9_-]+$/)
    .brand<B>();

export const AccountId = opaqueId('AccountId');
export type AccountId = z.infer<typeof AccountId>;

export const IdentityId = opaqueId('IdentityId');
export type IdentityId = z.infer<typeof IdentityId>;

export const MailboxId = opaqueId('MailboxId');
export type MailboxId = z.infer<typeof MailboxId>;

export const ConversationId = opaqueId('ConversationId');
export type ConversationId = z.infer<typeof ConversationId>;

export const MessageId = opaqueId('MessageId');
export type MessageId = z.infer<typeof MessageId>;

export const AttachmentId = opaqueId('AttachmentId');
export type AttachmentId = z.infer<typeof AttachmentId>;

export const DraftId = opaqueId('DraftId');
export type DraftId = z.infer<typeof DraftId>;

export const OutboxId = opaqueId('OutboxId');
export type OutboxId = z.infer<typeof OutboxId>;

/** An app-only folder (ADR 0025). */
export const FolderId = opaqueId('FolderId');
export type FolderId = z.infer<typeof FolderId>;

/** A routing rule of an app-only folder (ADR 0025). */
export const FolderRuleId = opaqueId('FolderRuleId');
export type FolderRuleId = z.infer<typeof FolderRuleId>;

/** Client-generated idempotency key for a mutation. */
export const OperationId = opaqueId('OperationId');
export type OperationId = z.infer<typeof OperationId>;

export const SessionId = opaqueId('SessionId');
export type SessionId = z.infer<typeof SessionId>;

/** ISO 8601 UTC instant, e.g. 2026-01-31T09:30:00.000Z. */
export const Instant = z.iso.datetime({ offset: false });
export type Instant = z.infer<typeof Instant>;

/** Opaque keyset-pagination cursor. Clients must not parse it. */
export const Cursor = z.string().min(1).max(1024);
export type Cursor = z.infer<typeof Cursor>;
