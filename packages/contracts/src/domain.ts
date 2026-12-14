import { z } from 'zod';
import { ErrorCategory } from './errors';
import { ProviderCapabilities, ProviderKind, TlsInfo } from './capabilities';
import { Topic } from './folders';
import {
  AccountId,
  AttachmentId,
  ConversationId,
  DraftId,
  FolderId,
  IdentityId,
  Instant,
  MailboxId,
  MessageId,
  OutboxId,
} from './ids';

export const EmailAddress = z.object({
  /** Display name exactly as received. Untrusted: never use it to decide who sent a message. */
  name: z.string().max(998).nullable(),
  /** The actual mailbox address. Always shown alongside the display name. */
  address: z.string().max(320),
});
export type EmailAddress = z.infer<typeof EmailAddress>;

/* ------------------------------------------------------------------ accounts */

export const SyncPhase = z.enum([
  'idle',
  'initial',
  'incremental',
  'backoff',
  'auth_required',
  'error',
  'paused',
]);
export type SyncPhase = z.infer<typeof SyncPhase>;

export const SyncState = z.object({
  phase: SyncPhase,
  lastSuccessAt: Instant.nullable(),
  lastAttemptAt: Instant.nullable(),
  nextRetryAt: Instant.nullable(),
  errorCategory: ErrorCategory.nullable(),
  /** Redacted, display-safe description. Never raw provider output. */
  errorMessage: z.string().nullable(),
  pendingMutations: z.number().int().nonnegative(),
  failedMutations: z.number().int().nonnegative(),
  progress: z
    .object({
      done: z.number().int().nonnegative(),
      total: z.number().int().nonnegative().nullable(),
    })
    .nullable(),
  /** How much history is held locally. */
  coverage: z.object({
    oldestSyncedAt: Instant.nullable(),
    complete: z.boolean(),
    messageCount: z.number().int().nonnegative(),
  }),
  tls: TlsInfo.nullable(),
});
export type SyncState = z.infer<typeof SyncState>;

export const Identity = z.object({
  id: IdentityId,
  accountId: AccountId,
  name: z.string().max(256),
  address: z.string().max(320),
  isDefault: z.boolean(),
  /** True only when the provider confirmed this address may be used as From. */
  providerConfirmed: z.boolean(),
  signatureText: z.string().max(10_000).nullable(),
});
export type Identity = z.infer<typeof Identity>;

export const Account = z.object({
  id: AccountId,
  provider: ProviderKind,
  presetId: z.string().nullable(),
  displayName: z.string().max(128),
  emailAddress: z.string().max(320),
  /** Index into the account colour ramp of the design tokens (0-7). */
  colorIndex: z.number().int().min(0).max(7),
  capabilities: ProviderCapabilities,
  identities: z.array(Identity),
  sync: SyncState,
  createdAt: Instant,
});
export type Account = z.infer<typeof Account>;

/* ----------------------------------------------------------------- mailboxes */

export const MailboxRole = z.enum([
  'inbox',
  'archive',
  'drafts',
  'sent',
  'trash',
  'junk',
  'all',
  'starred',
  'important',
]);
export type MailboxRole = z.infer<typeof MailboxRole>;

/** A provider folder (exclusive membership) or label (many-to-many membership). */
export const Mailbox = z.object({
  id: MailboxId,
  accountId: AccountId,
  kind: z.enum(['folder', 'label']),
  role: MailboxRole.nullable(),
  name: z.string().max(512),
  /** Hierarchy segments, root first, already decoded for display. */
  path: z.array(z.string().max(512)),
  parentId: MailboxId.nullable(),
  selectable: z.boolean(),
  unreadCount: z.number().int().nonnegative(),
  totalCount: z.number().int().nonnegative(),
});
export type Mailbox = z.infer<typeof Mailbox>;

/* ------------------------------------------------------- conversations/mail */

export const Priority = z.enum(['high', 'normal', 'low']);
export type Priority = z.infer<typeof Priority>;

export const ConversationSummary = z.object({
  id: ConversationId,
  accountId: AccountId,
  subject: z.string(),
  snippet: z.string(),
  /** Distinct senders, most recent last. */
  participants: z.array(EmailAddress),
  lastMessageAt: Instant,
  messageCount: z.number().int().positive(),
  unreadCount: z.number().int().nonnegative(),
  draftCount: z.number().int().nonnegative(),
  hasAttachments: z.boolean(),
  /** Provider-backed flag (Gmail STARRED, IMAP \Flagged). */
  starred: z.boolean(),
  /** App-only metadata: converges across this server's devices, invisible to other mail clients. */
  pinned: z.boolean(),
  /** App-only metadata. */
  priority: Priority,
  /** App-only snooze. Null when not snoozed. */
  snoozedUntil: Instant.nullable(),
  /** App-only folder (ADR 0025). Null when the conversation is in no folder. */
  folderId: FolderId.nullable(),
  /** Roles of the mailboxes holding at least one message of the conversation. */
  roles: z.array(MailboxRole),
  mailboxIds: z.array(MailboxId),
  /** True while a mutation for this conversation is queued or in flight. */
  pending: z.boolean(),
  /** True when the last mutation failed and needs attention. */
  failed: z.boolean(),
});
export type ConversationSummary = z.infer<typeof ConversationSummary>;

export const AttachmentMeta = z.object({
  id: AttachmentId,
  messageId: MessageId,
  /** Sanitized for display and download: no path separators or control characters. */
  filename: z.string().max(255),
  mimeType: z.string().max(255),
  sizeBytes: z.number().int().nonnegative(),
  inline: z.boolean(),
  /** Only inert formats can be previewed. Everything else is download-only. */
  preview: z.enum(['none', 'image', 'pdf', 'text']),
});
export type AttachmentMeta = z.infer<typeof AttachmentMeta>;

export const BodyState = z.enum(['pending', 'ready', 'too_large', 'error']);
export type BodyState = z.infer<typeof BodyState>;

export const MessageSummary = z.object({
  id: MessageId,
  accountId: AccountId,
  conversationId: ConversationId,
  from: EmailAddress.nullable(),
  to: z.array(EmailAddress),
  cc: z.array(EmailAddress),
  bcc: z.array(EmailAddress),
  replyTo: z.array(EmailAddress),
  /** Receiving alias when it can be established reliably (Delivered-To and similar), else null. */
  deliveredTo: z.string().nullable(),
  subject: z.string(),
  snippet: z.string(),
  sentAt: Instant.nullable(),
  receivedAt: Instant,
  unread: z.boolean(),
  starred: z.boolean(),
  answered: z.boolean(),
  isDraft: z.boolean(),
  hasAttachments: z.boolean(),
  sizeBytes: z.number().int().nonnegative(),
  mailboxIds: z.array(MailboxId),
  attachments: z.array(AttachmentMeta),
  bodyState: BodyState,
  /** Detected locally from headers when first stored (ADR 0025). Null: none, or stored before detection existed. */
  topic: Topic.nullable(),
});
export type MessageSummary = z.infer<typeof MessageSummary>;

export const ConversationDetail = z.object({
  conversation: ConversationSummary,
  /** Oldest first. */
  messages: z.array(MessageSummary),
});
export type ConversationDetail = z.infer<typeof ConversationDetail>;

/**
 * A message body prepared for display. `html` has been sanitized on the server
 * with a restrictive allowlist and must still only ever be rendered inside the
 * sandboxed, script-less, CSP-restricted reader frame, never in the app document.
 */
export const MessageBody = z.object({
  messageId: MessageId,
  html: z.string().nullable(),
  text: z.string().nullable(),
  /** Remote images referenced by the original message that were blocked. */
  blockedRemoteImages: z.number().int().nonnegative(),
  remoteImagesLoaded: z.boolean(),
  /** True when the body exceeded size limits and was cut. */
  truncated: z.boolean(),
  /**
   * `too_expensive`: this message cannot be displayed safely because it is
   * too expensive to process (the server's work budget was exceeded and is
   * not spent on it again until a cool-down has passed; a later open may then
   * succeed). `html` is null and `text` is a plain-text
   * fallback; the original can be downloaded with `getMessageSource`.
   */
  notice: z.enum(['too_expensive']).nullable(),
});
export type MessageBody = z.infer<typeof MessageBody>;

/* ---------------------------------------------------------------- composing */

export const DraftKind = z.enum(['new', 'reply', 'reply_all', 'forward']);
export type DraftKind = z.infer<typeof DraftKind>;

export const DraftAttachment = z.object({
  id: AttachmentId,
  filename: z.string().max(255),
  mimeType: z.string().max(255),
  sizeBytes: z.number().int().nonnegative(),
});
export type DraftAttachment = z.infer<typeof DraftAttachment>;

export const DraftContent = z.object({
  identityId: IdentityId,
  to: z.array(EmailAddress).max(500),
  cc: z.array(EmailAddress).max(500),
  bcc: z.array(EmailAddress).max(500),
  subject: z.string().max(998),
  bodyText: z.string().max(2_000_000),
  /** Optional rich-text body. Sanitized by the server before it is stored or sent. */
  bodyHtml: z.string().max(4_000_000).nullable(),
});
export type DraftContent = z.infer<typeof DraftContent>;

export const Draft = DraftContent.extend({
  id: DraftId,
  accountId: AccountId,
  kind: DraftKind,
  inReplyToMessageId: MessageId.nullable(),
  conversationId: ConversationId.nullable(),
  /** Monotonic revision used for optimistic concurrency (If-Match). */
  revision: z.number().int().positive(),
  attachments: z.array(DraftAttachment),
  updatedAt: Instant,
  /**
   * `local`: only on this server. `syncing`: a provider save is pending or
   * running. `synced`: also saved as a provider draft. `error`: the provider
   * save failed and is retried.
   */
  syncState: z.enum(['local', 'syncing', 'synced', 'error']),
  /**
   * A provider-side edit met unsaved local edits: both versions were kept as
   * separate drafts. Cleared when the draft is next edited.
   */
  syncConflict: z.boolean(),
});
export type Draft = z.infer<typeof Draft>;

export const OutboxStatus = z.enum([
  /** Inside the Undo Send window: not yet handed to the provider, cancellable. */
  'undo_window',
  'scheduled',
  'sending',
  'sent',
  'failed',
  /** The provider may have accepted the message. Never retried automatically. */
  'unknown',
  'cancelled',
]);
export type OutboxStatus = z.infer<typeof OutboxStatus>;

/**
 * What the owner may decide about an outbox item the server will not decide
 * alone. `mark_sent`: an `unknown` send did go out (finalise as sent, discard
 * the draft). `restore_draft`: return the draft to Drafts (an `unknown` send,
 * or a held one). `send_now`: send a held one now. Sends are never retried
 * automatically.
 */
export const OutboxAction = z.enum(['mark_sent', 'restore_draft', 'send_now']);
export type OutboxAction = z.infer<typeof OutboxAction>;

export const OutboxItem = z.object({
  id: OutboxId,
  accountId: AccountId,
  draftId: DraftId.nullable(),
  status: OutboxStatus,
  subject: z.string(),
  recipientCount: z.number().int().nonnegative(),
  /** When the message is due to be handed to the provider. */
  sendAt: Instant,
  createdAt: Instant,
  updatedAt: Instant,
  errorCategory: ErrorCategory.nullable(),
  errorMessage: z.string().nullable(),
  /**
   * Owner decisions this item waits for (empty for most items). An `unknown`
   * send offers `mark_sent` and `restore_draft` ("delivery uncertain"); a
   * scheduled send held because its time passed while the server was offline
   * (`failed`, draft still attached) offers `send_now` and `restore_draft`.
   */
  actions: z.array(OutboxAction),
});
export type OutboxItem = z.infer<typeof OutboxItem>;

/* -------------------------------------------------------------- preferences */

export const Preferences = z.object({
  theme: z.enum(['system', 'dark', 'oled', 'light']),
  density: z.enum(['comfortable', 'compact']),
  accent: z.enum(['indigo', 'blue', 'teal', 'green', 'amber', 'rose', 'graphite']),
  /** IANA timezone used for snooze presets and scheduled-send display. */
  timezone: z.string().max(64),
  undoSendSeconds: z.number().int().min(0).max(60),
  /** Remote images are never loaded automatically; `ask` offers a per-message button. */
  remoteImages: z.enum(['never', 'ask']),
  markReadOnOpen: z.boolean(),
  /** After Done/trash in the reader: open the next conversation or return to the list. */
  afterTriage: z.enum(['next', 'list']),
  snooze: z.object({
    morningHour: z.number().int().min(0).max(23),
    eveningHour: z.number().int().min(0).max(23),
    weekendDay: z.number().int().min(0).max(6),
    weekStartDay: z.number().int().min(0).max(6),
  }),
  notifications: z.object({
    enabled: z.boolean(),
    /** Off by default: notifications say "New email" without sender or subject. */
    showSender: z.boolean(),
    quietHours: z
      .object({ start: z.number().int().min(0).max(23), end: z.number().int().min(0).max(23) })
      .nullable(),
  }),
  updateChecks: z.boolean(),
});
export type Preferences = z.infer<typeof Preferences>;

export const DEFAULT_PREFERENCES: Preferences = {
  theme: 'system',
  density: 'comfortable',
  accent: 'indigo',
  timezone: 'UTC',
  undoSendSeconds: 10,
  remoteImages: 'ask',
  markReadOnOpen: true,
  afterTriage: 'next',
  snooze: { morningHour: 8, eveningHour: 18, weekendDay: 6, weekStartDay: 1 },
  notifications: { enabled: false, showSender: false, quietHours: null },
  updateChecks: false,
};
