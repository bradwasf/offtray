import { z } from 'zod';
import { AccountId, FolderId, FolderRuleId, Instant } from './ids';

/*
 * App-only folders and routing rules (ADR 0025). Folders live in Offtray's
 * store like pins and snoozes: they span every account, converge across the
 * owner's devices and are invisible to other mail clients. Routing never
 * writes to a provider.
 */

/**
 * A topic detected locally from a message's headers when it is first stored
 * (List-Post, Auto-Submitted, List-Unsubscribe, Precedence and a fixed list of
 * automated sender names). Never decided by a model.
 */
export const Topic = z.enum(['newsletter', 'notification', 'mailing_list']);
export type Topic = z.infer<typeof Topic>;

export const MAX_FOLDERS = 100;
export const MAX_FOLDER_RULES = 1000;

export const FolderName = z.string().trim().min(1).max(64);

/**
 * `sender`: the first From address, exactly (lowercased). `domain`: the From
 * domain or any subdomain of it (lowercased, no `@`). `topic`: a `Topic`.
 */
export const FolderRuleKind = z.enum(['sender', 'domain', 'topic']);
export type FolderRuleKind = z.infer<typeof FolderRuleKind>;

/**
 * Sends matching new inbox mail to a folder. Precedence is by specificity:
 * `sender`, then the longest matching `domain`, then `topic`; an
 * account-specific rule beats an every-account rule.
 */
export const FolderRule = z.object({
  id: FolderRuleId,
  folderId: FolderId,
  kind: FolderRuleKind,
  /** Normalized value: lowercased address, lowercased domain, or a `Topic`. */
  value: z.string().min(1).max(320),
  /** The account the rule applies to; `null` for every account. */
  accountId: AccountId.nullable(),
  createdAt: Instant,
});
export type FolderRule = z.infer<typeof FolderRule>;

export const Folder = z.object({
  id: FolderId,
  name: FolderName,
  /** Index into the account colour ramp of the design tokens (0-7). */
  colorIndex: z.number().int().min(0).max(7),
  /**
   * True: conversations in this folder leave Offtray's Inbox, Unread and
   * Priority views, and routed mail does not notify. The provider's inbox is
   * unchanged either way.
   */
  skipInbox: z.boolean(),
  /** Sidebar order, ascending. */
  position: z.number().int().nonnegative(),
  /** Conversations in the folder with unread mail (as listed by the folder view). */
  unreadCount: z.number().int().nonnegative(),
  /** Conversations listed by the folder view. */
  totalCount: z.number().int().nonnegative(),
  /** Oldest first. */
  rules: z.array(FolderRule).max(MAX_FOLDER_RULES),
  createdAt: Instant,
  updatedAt: Instant,
});
export type Folder = z.infer<typeof Folder>;

export const FolderList = z.object({ items: z.array(Folder).max(MAX_FOLDERS) });
export type FolderList = z.infer<typeof FolderList>;

/** `conflict` when the name is taken (ignoring case) or the folder limit is reached. */
export const CreateFolderRequest = z.object({
  name: FolderName,
  colorIndex: z.number().int().min(0).max(7).default(0),
  skipInbox: z.boolean(),
});
export type CreateFolderRequest = z.infer<typeof CreateFolderRequest>;

/** Every field optional; `position` moves the folder and renumbers the rest. */
export const UpdateFolderRequest = z
  .object({
    name: FolderName.optional(),
    colorIndex: z.number().int().min(0).max(7).optional(),
    skipInbox: z.boolean().optional(),
    position: z.number().int().nonnegative().optional(),
  })
  .refine((r) => Object.values(r).some((v) => v !== undefined), {
    message: 'at least one field is required',
  });
export type UpdateFolderRequest = z.infer<typeof UpdateFolderRequest>;

/**
 * The server normalizes `value` (trims, lowercases) and rejects a malformed
 * one with `validation_failed` on `value`. `conflict` when the same kind,
 * value and account already route to a folder, or the rule limit is reached.
 */
export const CreateFolderRuleRequest = z.object({
  kind: FolderRuleKind,
  value: z.string().trim().min(1).max(320),
  accountId: AccountId.nullable(),
  /**
   * Also file existing inbox conversations that match and are in no folder
   * (and were not taken out of one by hand). At most 5,000 per request.
   */
  applyToExisting: z.boolean().default(false),
});
export type CreateFolderRuleRequest = z.infer<typeof CreateFolderRuleRequest>;

export const CreateFolderRuleResult = z.object({
  rule: FolderRule,
  /** Existing conversations filed because of `applyToExisting`. */
  filedConversations: z.number().int().nonnegative(),
});
export type CreateFolderRuleResult = z.infer<typeof CreateFolderRuleResult>;
